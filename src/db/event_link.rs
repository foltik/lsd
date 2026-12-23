use rand::Rng;
use rand::rngs::OsRng;

use crate::prelude::*;

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct EventLink {
    pub id: i64,
    pub event_id: i64,
    pub token: String,
    pub slug: String,
    pub description: String,
    pub password: Option<String>,
    pub capacity: i64,
    pub separate_spots: bool,
    pub bypass_closed: bool,
    pub spots_per_person: Option<i64>,
    pub closed: bool,

    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

#[derive(Debug, serde::Deserialize)]
pub struct UpdateEventLink {
    pub slug: String,
    pub description: String,
    pub password: Option<String>,
    pub capacity: i64,
    pub separate_spots: bool,
    #[serde(default)]
    pub bypass_closed: bool,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub spots_per_person: Option<i64>,
    #[serde(default)]
    pub closed: bool,
    #[serde(deserialize_with = "from_json")]
    pub spots: Vec<LinkSpot>,
}

#[derive(Debug, serde::Deserialize)]
pub struct LinkSpot {
    pub spot_id: i64,
    pub qty_total: i64,
}

pub fn empty_as_none<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<i64>, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    match s.as_str() {
        "" => Ok(None),
        s => s.parse().map(Some).map_err(serde::de::Error::custom),
    }
}

fn from_json<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<LinkSpot>, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    serde_json::from_str(&s).map_err(serde::de::Error::custom)
}

#[derive(Debug, serde::Serialize)]
pub struct EventLinkWithUses {
    pub id: i64,
    pub token: String,
    pub slug: String,
    pub description: String,
    pub password: Option<String>,
    pub capacity: i64,
    pub separate_spots: bool,
    pub bypass_closed: bool,
    pub spots_per_person: Option<i64>,
    pub closed: bool,
    pub uses: i64,
    pub rsvp_count: i64,
}

impl EventLink {
    pub async fn lookup_by_id(db: &Db, event_id: i64, id: i64) -> Result<Option<EventLink>> {
        Ok(
            sqlx::query_as!(Self, "SELECT * FROM event_links WHERE event_id = ? AND id = ?", event_id, id)
                .fetch_optional(db)
                .await?,
        )
    }

    pub async fn lookup_by_slug(db: &Db, event_id: i64, slug: &str) -> Result<Option<EventLink>> {
        Ok(sqlx::query_as!(
            Self,
            "SELECT * FROM event_links WHERE event_id = ? AND slug = ?",
            event_id,
            slug,
        )
        .fetch_optional(db)
        .await?)
    }

    /// List an event's links with use counts for the admin page.
    pub async fn list_for_event(db: &Db, event_id: i64) -> Result<Vec<EventLinkWithUses>> {
        Ok(sqlx::query_as!(
            EventLinkWithUses,
            r#"SELECT
                 l.id,
                 l.token,
                 l.slug,
                 l.description,
                 l.password,
                 l.capacity,
                 l.separate_spots,
                 l.bypass_closed,
                 l.spots_per_person,
                 l.closed,
                 SUM(CASE WHEN s.status IN ('contribution', 'payment_pending', 'payment_confirmed', 'refund_pending', 'refund_confirmed') THEN 1 ELSE 0 END) AS "uses!: i64",
                 SUM(CASE WHEN s.status IN ('payment_pending', 'payment_confirmed', 'refund_pending', 'refund_confirmed') THEN 1 ELSE 0 END) AS "rsvp_count!: i64"
               FROM event_links l
               LEFT JOIN (rsvps r JOIN rsvp_sessions s ON s.id = r.session_id) ON s.link_id = l.id
               WHERE l.event_id = ?
               GROUP BY l.id
               ORDER BY l.created_at"#,
            event_id,
        )
        .fetch_all(db)
        .await?)
    }

    pub async fn create(db: &Db, event_id: i64, link: &UpdateEventLink) -> Result<i64> {
        let token = format!("{:08x}", OsRng.r#gen::<u64>());
        let row = sqlx::query!(
            "INSERT INTO event_links (event_id, token, slug, description, password, capacity, separate_spots, bypass_closed, spots_per_person, closed)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            event_id,
            token,
            link.slug,
            link.description,
            link.password,
            link.capacity,
            link.separate_spots,
            link.bypass_closed,
            link.spots_per_person,
            link.closed,
        )
        .execute(db)
        .await?;
        Ok(row.last_insert_rowid())
    }

    pub async fn update(db: &Db, id: i64, link: &UpdateEventLink) -> Result<()> {
        sqlx::query!(
            "UPDATE event_links
               SET slug = ?,
                   description = ?,
                   password = ?,
                   capacity = ?,
                   separate_spots = ?,
                   bypass_closed = ?,
                   spots_per_person = ?,
                   closed = ?,
                   updated_at = CURRENT_TIMESTAMP
               WHERE id = ?",
            link.slug,
            link.description,
            link.password,
            link.capacity,
            link.separate_spots,
            link.bypass_closed,
            link.spots_per_person,
            link.closed,
            id,
        )
        .execute(db)
        .await?;
        Ok(())
    }

    pub async fn set_spots(db: &Db, link_id: i64, spots: &[LinkSpot]) -> Result<()> {
        sqlx::query!("DELETE FROM link_spots WHERE link_id = ?", link_id)
            .execute(db)
            .await?;
        for spot in spots {
            sqlx::query!(
                "INSERT INTO link_spots (link_id, spot_id, qty_total) VALUES (?, ?, ?)",
                link_id,
                spot.spot_id,
                spot.qty_total,
            )
            .execute(db)
            .await?;
        }
        Ok(())
    }

    /// Total capacity of an event's links with separate spots.
    pub async fn separate_capacity_for_event(db: &Db, event_id: i64) -> Result<i64> {
        Ok(sqlx::query_scalar!(
            r#"SELECT CAST(COALESCE(SUM(capacity), 0) AS INT) AS "capacity!: i64"
               FROM event_links
               WHERE event_id = ? AND separate_spots"#,
            event_id,
        )
        .fetch_one(db)
        .await?)
    }

    /// Delete a link *and* its spots, rsvps, manual rsvps, and rsvp_sessions.
    pub async fn delete(db: &Db, id: i64) -> Result<()> {
        sqlx::query!("DELETE FROM link_spots WHERE link_id = ?", id).execute(db).await?;
        sqlx::query!("DELETE FROM manual_rsvps WHERE link_id = ?", id)
            .execute(db)
            .await?;
        sqlx::query!(
            "DELETE FROM rsvps WHERE session_id IN (SELECT id FROM rsvp_sessions WHERE link_id = ?)",
            id
        )
        .execute(db)
        .await?;
        sqlx::query!("DELETE FROM rsvp_sessions WHERE link_id = ?", id)
            .execute(db)
            .await?;
        sqlx::query!("DELETE FROM event_links WHERE id = ?", id).execute(db).await?;
        Ok(())
    }
}
