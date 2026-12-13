-- Ordered language preferences, series track rules, remembered subtitle
-- delays and online subtitles, and offline downloads with the profiles that
-- keep them.

-- Single spoken and subtitle languages become ordered lists. A missing
-- spoken language meant the original audio, which the default list keeps.
UPDATE profile_settings
    SET json = json_set(json, '$.audio_languages', json_array(json_extract(json, '$.audio_language')))
    WHERE json_valid(json) AND json_type(json, '$.audio_language') = 'text';
UPDATE profile_settings
    SET json = json_set(json, '$.subtitle_languages', json_array(json_extract(json, '$.subtitle_language')))
    WHERE json_valid(json) AND json_type(json, '$.subtitle_language') = 'text';
UPDATE profile_settings
    SET json = json_remove(json, '$.audio_language', '$.subtitle_language')
    WHERE json_valid(json);

-- A profile's own track choices for one series.
CREATE TABLE track_rules (
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    catalog_id INTEGER NOT NULL REFERENCES catalog_titles (id) ON DELETE CASCADE,
    -- Validated JSON. Unset fields keep the profile's settings.
    json TEXT NOT NULL,
    PRIMARY KEY (profile_id, catalog_id)
) WITHOUT ROWID;

-- The viewer's manual subtitle delay for one subtitle of one media file.
-- `media` is a torrent's info hash and file index or a local path, and
-- `subtitle` names the track by language, title and flags.
CREATE TABLE subtitle_delays (
    media TEXT NOT NULL,
    subtitle TEXT NOT NULL,
    delay_ms INTEGER NOT NULL CHECK (abs(delay_ms) <= 600000),
    PRIMARY KEY (media, subtitle)
) WITHOUT ROWID;

-- Subtitles fetched from a provider for a work. The text is kept here, so
-- clearing the disposable cache keeps them, a replay needs no provider and
-- an offline download can save them beside the video.
CREATE TABLE subtitle_matches (
    work_id INTEGER NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    -- ISO 639-1.
    language TEXT NOT NULL,
    forced INTEGER NOT NULL DEFAULT 0 CHECK (forced IN (0, 1)),
    hearing_impaired INTEGER NOT NULL DEFAULT 0 CHECK (hearing_impaired IN (0, 1)),
    release TEXT NOT NULL DEFAULT '',
    -- A safe file name with the subtitle's extension.
    name TEXT NOT NULL,
    body BLOB NOT NULL CHECK (length(body) <= 4194304),
    added_ms INTEGER NOT NULL,
    PRIMARY KEY (work_id, provider, provider_id)
) WITHOUT ROWID;

-- Deliberate offline copies, outside the media cache. A download keeps its
-- torrent's metainfo, so it can resume without the network and outlive the
-- library title that started it.
CREATE TABLE downloads (
    id INTEGER PRIMARY KEY,
    work_id INTEGER REFERENCES works (id) ON DELETE SET NULL,
    info_hash TEXT NOT NULL REFERENCES torrents (info_hash),
    file_index INTEGER NOT NULL CHECK (file_index >= 0),
    title TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size >= 0),
    -- The folder chosen in Settings when it started.
    root TEXT NOT NULL,
    -- Its own folder inside root, and the video's file name in that folder.
    folder TEXT NOT NULL,
    file_name TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN
        ('queued', 'running', 'paused', 'verifying', 'complete', 'failed', 'missing')),
    -- Contiguous verified bytes from the start of the file.
    done INTEGER NOT NULL DEFAULT 0 CHECK (done >= 0),
    error TEXT,
    created_ms INTEGER NOT NULL,
    completed_ms INTEGER,
    UNIQUE (info_hash, file_index)
);

CREATE INDEX downloads_by_work ON downloads (work_id);

-- Profiles that keep a download. Removing a profile keeps the files.
CREATE TABLE download_owners (
    download_id INTEGER NOT NULL REFERENCES downloads (id) ON DELETE CASCADE,
    profile_id INTEGER NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    added_ms INTEGER NOT NULL,
    PRIMARY KEY (download_id, profile_id)
) WITHOUT ROWID;

-- Files saved beside a completed download's video.
CREATE TABLE download_files (
    download_id INTEGER NOT NULL REFERENCES downloads (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('subtitle', 'details', 'poster')),
    language TEXT,
    PRIMARY KEY (download_id, name)
) WITHOUT ROWID;
