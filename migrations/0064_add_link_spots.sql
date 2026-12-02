ALTER TABLE event_links RENAME COLUMN bypass_capacity TO separate_spots;

CREATE TABLE link_spots (
    link_id INTEGER NOT NULL,
    spot_id INTEGER NOT NULL,
    qty_total INTEGER NOT NULL,
    PRIMARY KEY (link_id, spot_id)
);

-- Backfill bypass_capacity events into separate spot links, copying the associated event's spots
INSERT INTO link_spots (link_id, spot_id, qty_total)
    SELECT l.id, s.id, s.qty_total
    FROM event_links l
    JOIN event_spots es ON es.event_id = l.event_id
    JOIN spots s ON s.id = es.spot_id
    WHERE l.separate_spots;
