CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS tags (
    code TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, explain TEXT NOT NULL DEFAULT '',
    icon TEXT NOT NULL DEFAULT '', rev TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS attachments (
    digest TEXT PRIMARY KEY, mime TEXT NOT NULL, bytes INTEGER NOT NULL CHECK(bytes>0),
    sha256 TEXT NOT NULL, rev TEXT NOT NULL DEFAULT ''
);
-- image_digest is NULL for text notes. The foreign key only ever applies to
-- real images: storing '' instead would make every text note violate it (a
-- deferred foreign key is checked when the transaction commits).
CREATE TABLE IF NOT EXISTS items (
    id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK(kind IN ('text','image')),
    content TEXT NOT NULL DEFAULT '', remark TEXT NOT NULL DEFAULT '', content_type TEXT NOT NULL DEFAULT '',
    code_lang TEXT NOT NULL DEFAULT '', created_ms INTEGER NOT NULL, rev TEXT NOT NULL DEFAULT '',
    image_digest TEXT DEFAULT NULL, image_mime TEXT NOT NULL DEFAULT '', image_bytes INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY(image_digest) REFERENCES attachments(digest) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_ms DESC,id);
CREATE INDEX IF NOT EXISTS idx_items_image ON items(image_digest);
CREATE TABLE IF NOT EXISTS item_tags (
    item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    tag_code TEXT NOT NULL REFERENCES tags(code) ON DELETE CASCADE,
    rank INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(item_id,tag_code)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_item_tags_tag ON item_tags(tag_code,item_id);
CREATE TABLE IF NOT EXISTS usage_log (
    item_id TEXT PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
    count INTEGER NOT NULL CHECK(count>=0), use_at_ms INTEGER NOT NULL, rev TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_usage_time ON usage_log(use_at_ms DESC);
CREATE TABLE IF NOT EXISTS tag_pins (tag_code TEXT PRIMARY KEY REFERENCES tags(code) ON DELETE CASCADE, item_ids TEXT NOT NULL DEFAULT '');
CREATE TABLE IF NOT EXISTS deleted_items (id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS deleted_tags (id TEXT PRIMARY KEY);
CREATE VIRTUAL TABLE IF NOT EXISTS fts_items USING fts5(item_id UNINDEXED,content,remark,tokenize='unicode61 remove_diacritics 2');
