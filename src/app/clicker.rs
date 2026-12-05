use chrono::{TimeZone, Timelike};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use tokio::net::UdpSocket;

use crate::db::clicker::{ClickerDelta, ClickerStats};
use crate::db::event::Event;
use crate::prelude::*;
use crate::utils::config::ClickerConfig;

pub fn add_routes(router: AppRouter) -> AppRouter {
    router.restricted_routes(User::CLICKER, |r| {
        r.route("/clicker", get(page)).route("/events/{id}/clicker", get(event_page))
    })
}

const HMAC_LEN: usize = 16;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct ClickerPacketHeader {
    ticks: u64,
    ticks_per_second: u32,
    firmware: [u8; 4],
    boot_ticks: u64,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct ClickerPacketSample {
    ticks: u64,
    time_awake: u32,
    time_doze: u32,
    time_asleep: u32,
    voltage: u16,
    rssi: i8,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct ClickerPacketEntry {
    id: u64,
}

impl ClickerPacketEntry {
    const SIGN: u64 = 1 << 63;

    fn rtc_ticks(&self) -> u64 {
        self.id & !Self::SIGN
    }

    fn delta(&self) -> i64 {
        if self.id & Self::SIGN != 0 { -1 } else { 1 }
    }
}

pub fn serve(config: ClickerConfig, db: Db) {
    tokio::spawn(async move {
        let socket = UdpSocket::bind(config.addr).await.expect("clicker::bind()");
        tracing::info!("Listening for clicker at {}", config.addr);

        let hmac = config.hmac;
        let mut boot: Option<(u64, NaiveDateTime)> = None;
        let mut buf = [0u8; 1500];
        loop {
            let Ok((len, from)) = socket.recv_from(&mut buf).await else {
                continue;
            };
            match handle(&db, &hmac, &buf[..len], &mut boot).await {
                Ok(reply) => {
                    let _ = socket.send_to(&reply, from).await;
                }
                Err(e) => tracing::warn!("clicker: {from}: {e:?}"),
            }
        }
    });
}

fn read<T: Copy>(bytes: &[u8]) -> T {
    unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast()) }
}

async fn handle(
    db: &Db, hmac: &Hmac<Sha256>, packet: &[u8], boot: &mut Option<(u64, NaiveDateTime)>,
) -> Result<Vec<u8>> {
    if packet.len() < HMAC_LEN + size_of::<ClickerPacketHeader>() + 1 {
        bail!("packet too short");
    }
    let payload_len = packet.len() - HMAC_LEN;

    let (payload, tag) = packet.split_at(payload_len);
    if hmac.clone().chain_update(payload).verify_truncated_left(tag).is_err() {
        bail!("bad tag");
    }

    let h: ClickerPacketHeader = read(payload);
    let ticks_per_second = h.ticks_per_second.max(1) as u64;
    let ago = |ticks: u64| {
        chrono::Duration::milliseconds((h.ticks.saturating_sub(ticks) * 1000 / ticks_per_second) as i64)
    };
    let now = Utc::now();

    let boot_time = match *boot {
        Some((ticks, at)) if ticks == h.boot_ticks => at,
        _ => {
            let at = (now - ago(h.boot_ticks)).naive_utc();
            *boot = Some((h.boot_ticks, at));
            at
        }
    };

    let body = &payload[size_of::<ClickerPacketHeader>()..];
    let samples_len = body[0] as usize * size_of::<ClickerPacketSample>();
    let Some((samples, entries)) = body[1..].split_at_checked(samples_len) else {
        bail!("samples truncated");
    };

    for bytes in samples.as_chunks::<{ size_of::<ClickerPacketSample>() }>().0 {
        let sample: ClickerPacketSample = read(bytes);
        let stats = ClickerStats {
            time: (now - ago(sample.ticks)).naive_utc(),
            boot: boot_time,
            ticks: sample.ticks as i64,
            voltage: sample.voltage as i64,
            rssi: sample.rssi as i64,
            time_awake: sample.time_awake as i64,
            time_doze: sample.time_doze as i64,
            time_asleep: sample.time_asleep as i64,
            firmware: hex::encode(h.firmware),
        };
        ClickerStats::create(db, &stats).await?;
    }

    for bytes in entries.as_chunks::<{ size_of::<ClickerPacketEntry>() }>().0 {
        let entry: ClickerPacketEntry = read(bytes);
        let delta = ClickerDelta {
            id: entry.id as i64,
            time: (now - ago(entry.rtc_ticks())).naive_utc(),
            delta: entry.delta(),
        };
        ClickerDelta::create(db, &delta).await?;
    }
    let event = Event::current(db).await?;
    let count = match &event {
        Some(event) => ClickerDelta::count_for_current_event(db, event.id).await?.max(0) as u32,
        None => 0,
    };
    let title = event.as_ref().map_or("No Event", |e| e.title.as_str());

    let time = now.with_timezone(&config().app.tz).num_seconds_from_midnight();

    let mut reply = Vec::with_capacity(16 + title.len() + HMAC_LEN);
    reply.extend(h.ticks.to_le_bytes());
    reply.extend(time.to_le_bytes());
    reply.extend(count.to_le_bytes());
    reply.extend(title.as_bytes());

    let tag = hmac.clone().chain_update(&reply).finalize().into_bytes();
    reply.extend(&tag[..HMAC_LEN]);

    Ok(reply)
}

/// The current or most recent event's clicker page.
async fn page(State(state): State<SharedAppState>) -> HtmlResult {
    let event = match Event::current(&state.db).await? {
        Some(event) => event,
        None => ClickerDelta::events_with_clicks(&state.db)
            .await?
            .into_iter()
            .next()
            .ok_or_else(not_found)?,
    };
    Ok(Redirect::to(&format!("/events/{}/clicker", event.id)).into_response())
}

async fn event_page(
    user: Option<User>, State(state): State<SharedAppState>, Path(id): Path<i64>,
) -> HtmlResult {
    // Event (time, count) series in unix millis.
    #[derive(serde::Serialize)]
    struct Point {
        t: i64,
        count: i64,
    }
    #[derive(serde::Serialize)]
    struct Series {
        title: String,
        start: i64,
        end: i64,
        points: Vec<Point>,
    }

    // Event data.
    #[derive(serde::Serialize)]
    struct Data {
        updated: Option<i64>,
        capacity: i64,
        curr: Series,
        similar: Vec<Series>,
    }

    #[derive(Template, WebTemplate)]
    #[template(path = "events/clicker.html")]
    struct Html {
        user: Option<User>,
        curr_event: Event,
        all_events: Vec<Event>,
        data: Data,
    }

    let curr_event = Event::lookup_by_id(&state.db, id).await?.ok_or_else(not_found)?;
    let mut all_events = ClickerDelta::events_with_clicks(&state.db).await?;
    if !all_events.iter().any(|e| e.id == curr_event.id) {
        let i = all_events.partition_point(|e| e.start > curr_event.start);
        all_events.insert(i, curr_event.clone());
    }

    // Heuristics for deciding if an event is similar in start time or duration.
    const SIMILAR_START_MINUTES: i64 = 2 * 60;
    const SIMILAR_DURATION_MINUTES: i64 = 2 * 60;
    let mut similar_events: Vec<&Event> = all_events
        .iter()
        .filter(|e| e.id != curr_event.id)
        .filter(|e| delta_minutes(e.start, curr_event.start) <= SIMILAR_START_MINUTES)
        .filter(|e| (e.duration() - curr_event.duration()).num_minutes().abs() <= SIMILAR_DURATION_MINUTES)
        .collect();
    similar_events.sort_by_key(|e| (e.start - curr_event.start).abs());

    // Calculate timeseries
    async fn series_for_event(db: &Db, event: &Event) -> Result<Series> {
        let mut count = 0;
        let points = ClickerDelta::for_event(db, event.id)
            .await?
            .into_iter()
            .map(|d| {
                count += d.delta;
                Point { t: unix_millis(d.time), count }
            })
            .collect();
        Ok(Series {
            title: event.title.clone(),
            start: unix_millis(event.start),
            end: unix_millis(event.end()),
            points,
        })
    }

    let data = Data {
        updated: ClickerStats::last_heard(&state.db).await?.map(unix_millis),
        capacity: curr_event.capacity,
        curr: series_for_event(&state.db, &curr_event).await?,
        similar: {
            let mut similar = Vec::new();
            for e in similar_events {
                similar.push(series_for_event(&state.db, e).await?);
            }
            similar
        },
    };

    Ok(Html { user, curr_event, all_events, data }.into_response())
}

pub fn unix_millis(t: NaiveDateTime) -> i64 {
    t.and_utc().timestamp_millis()
}

pub fn delta_minutes(a: NaiveDateTime, b: NaiveDateTime) -> i64 {
    const DAY: i64 = 24 * 60;
    let minute_of_day = |t: NaiveDateTime| {
        let local = config().app.tz.from_utc_datetime(&t);
        (local.hour() * 60 + local.minute()) as i64
    };
    let d = (minute_of_day(a) - minute_of_day(b)).rem_euclid(DAY);
    d.min(DAY - d)
}
