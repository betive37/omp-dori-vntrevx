-- Only the initial direct thread route can vouch for these words. A missing
-- value, including on old hand-offs, confers no work-session authority.
ALTER TABLE handoffs ADD COLUMN thread_owner_text TEXT;
