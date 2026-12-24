-- One row per event. Rows are only ever added.
CREATE TABLE entry (
  id INTEGER PRIMARY KEY,
  item TEXT NOT NULL,           -- owner/name#12
  seq INTEGER NOT NULL,         -- 1, 2, 3 ... within the item
  at INTEGER NOT NULL,          -- milliseconds since 1970, UTC
  from_stage TEXT,              -- NULL in an item's first row
  to_stage TEXT NOT NULL,
  event TEXT NOT NULL CHECK (json_valid(event)),
  kind TEXT GENERATED ALWAYS AS (event ->> 'kind'),
  UNIQUE (item, seq)
) STRICT;

CREATE TRIGGER entry_is_never_changed BEFORE UPDATE ON entry
BEGIN SELECT RAISE(ABORT, 'a ledger entry is never changed'); END;

CREATE TRIGGER entry_is_never_deleted BEFORE DELETE ON entry
BEGIN SELECT RAISE(ABORT, 'a ledger entry is never deleted'); END;

-- The next row starts where the last one ended, whoever writes it.
CREATE TRIGGER entry_follows_the_last_one BEFORE INSERT ON entry
WHEN NEW.seq IS NOT 1 + (SELECT coalesce(max(seq), 0) FROM entry WHERE item = NEW.item)
  OR NEW.from_stage IS NOT (SELECT to_stage FROM entry WHERE item = NEW.item ORDER BY seq DESC LIMIT 1)
BEGIN SELECT RAISE(ABORT, 'a ledger entry must follow the last one'); END;
