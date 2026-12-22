-- A work promise can outlive the first session opened for it. Look for siblings
-- by the exact request, or for the newest session in the answer's thread, without
-- reading unrelated (including long-closed) sessions on every check.
CREATE INDEX lanes_origin ON lanes (json_extract(record, '$.origin'), opened_ms DESC, key)
    WHERE json_valid(record) AND json_extract(record, '$.origin') IS NOT NULL;
CREATE INDEX lanes_thread ON lanes (thread, opened_ms DESC, key) WHERE thread IS NOT NULL;
CREATE INDEX reports_at ON reports (key, at_ms);
