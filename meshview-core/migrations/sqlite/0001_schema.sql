-- The schema, from nothing. Times are microseconds since the epoch, always as
-- this program received or recorded them, never as an observer or a node says.

-- A packet, once, however many observers heard it and however many times: the
-- packet's identity is the firmware's own hash of it, the first eight bytes of a
-- SHA-256 of its type and payload, read as a signed 64-bit number. Copies of a
-- flood heard along different paths have the same hash, and are one packet.
--
-- `raw` is the first copy received, byte for byte. What else there is to know
-- of the packet is read from it; the type and route are columns only because
-- the pages filter by them.
--
-- `from_node_id` is the node that sent it, when the packet proves it: an advert
-- whose signature holds. Who sent any other is not in it, or not provably.
CREATE TABLE packet (
	id BIGINT NOT NULL,
	payload_type SMALLINT NOT NULL,
	route_type SMALLINT NOT NULL,
	payload_version SMALLINT NOT NULL,
	raw BLOB NOT NULL,
	first_seen_us BIGINT NOT NULL,
	from_node_id BIGINT,
	PRIMARY KEY (id)
);
CREATE INDEX idx_packet_first_seen_us ON packet (first_seen_us);
CREATE INDEX idx_packet_payload_type_first_seen_us ON packet (payload_type, first_seen_us);
CREATE INDEX idx_packet_from_node_id_first_seen_us ON packet (from_node_id, first_seen_us);

-- A node: anything with a public key, which is its identity. Name, type and
-- position are only ever written from an advert whose signature holds and
-- whose timestamp is newer than the last one taken, as the firmware takes
-- them. An observer has a row from the moment it publishes, with nothing but
-- its key until its own advert is heard.
--
-- `advert_ts` is the node's own clock, often wrong: it is kept only to refuse
-- an older advert played again, and never shown as a date.
CREATE TABLE node (
	id INTEGER NOT NULL,
	public_key BLOB NOT NULL,
	node_type SMALLINT,
	name TEXT,
	lat REAL,
	lon REAL,
	advert_ts BIGINT,
	advert_packet_id BIGINT,
	first_seen_us BIGINT NOT NULL,
	last_advert_us BIGINT,
	PRIMARY KEY (id)
);
-- Unique, and also what finds the nodes a path's prefix may stand for: a
-- prefix is a range of keys.
CREATE UNIQUE INDEX idx_node_public_key ON node (public_key);
CREATE INDEX idx_node_last_advert_us ON node (last_advert_us);
CREATE INDEX idx_node_name ON node (lower(name));
-- For the cleanup, which keeps the advert each node was last taken from.
CREATE INDEX idx_node_advert_packet_id ON node (advert_packet_id);

-- Every time an observer heard a packet: a flood can reach one observer more
-- than once, along different paths. `path` is as it came, the hops' prefixes
-- one after another, `path_hash_size` bytes each; which nodes they stand for is
-- worked out when it is shown, never stored. The signal is the observer's
-- word, when it gives it. A packet's sightings are found by the start of the
-- primary key, with no index of their own.
CREATE TABLE packet_seen (
	packet_id BIGINT NOT NULL,
	observer_id INTEGER NOT NULL,
	rx_time_us BIGINT NOT NULL,
	path BLOB NOT NULL,
	path_hash_size SMALLINT NOT NULL,
	snr REAL,
	rssi INTEGER,
	score INTEGER,
	PRIMARY KEY (packet_id, observer_id, rx_time_us),
	FOREIGN KEY (packet_id) REFERENCES packet (id),
	FOREIGN KEY (observer_id) REFERENCES node (id)
);
CREATE INDEX idx_packet_seen_observer_id_rx_time_us ON packet_seen (observer_id, rx_time_us);

-- The links between nodes that paths show: two hops one after the other in a
-- flooded packet's path, the first sent it and the second heard it, with an
-- advert's signer before the first hop and the observer after the last. Each
-- hop as it came, the prefix of a key or, when known, the whole key; which
-- nodes the prefixes stand for is worked out when they are shown. Links of
-- two one-byte prefixes are not kept: a byte names no node for sure. Fed as
-- packets are heard, by the hour, each packet once a link however many
-- observers heard it; the SNR is that of the last link, as its observer gave it.
CREATE TABLE link_hour (
	from_hop BLOB NOT NULL,
	to_hop BLOB NOT NULL,
	hour_us BIGINT NOT NULL,
	packets INTEGER NOT NULL,
	snr_sum REAL NOT NULL,
	snr_count INTEGER NOT NULL,
	snr_max REAL,
	last_us BIGINT NOT NULL,
	PRIMARY KEY (from_hop, hour_us, to_hop)
);
CREATE INDEX idx_link_hour_to_hop_hour_us ON link_hour (to_hop, hour_us);
-- For the links of the whole mesh in a period, and the cleanup.
CREATE INDEX idx_link_hour_hour_us ON link_hour (hour_us);

-- How many packets of each type and route were first heard, and how many times
-- packets were heard, in each hour, by the time they were. Fed as packets are
-- heard, for the stats to read hours rather than every packet.
CREATE TABLE packet_hour (
	hour_us BIGINT NOT NULL,
	payload_type SMALLINT NOT NULL,
	route_type SMALLINT NOT NULL,
	packets INTEGER NOT NULL,
	sightings INTEGER NOT NULL,
	PRIMARY KEY (hour_us, payload_type, route_type)
);

-- How many times flooded packets were heard, in each hour, by the size of
-- their path's hashes and how many hops they came after.
CREATE TABLE path_hour (
	hour_us BIGINT NOT NULL,
	hash_size SMALLINT NOT NULL,
	hops SMALLINT NOT NULL,
	sightings INTEGER NOT NULL,
	PRIMARY KEY (hour_us, hash_size, hops)
);

-- What each node did in each hour, by what names it: its whole key, for its
-- adverts, or a prefix of two or three bytes, for the flooded packets a path
-- shows it relayed, each packet once however many observers heard it. Of its
-- adverts, how many were heard and, adding up each one's, how many observers
-- heard them. Fed as packets are heard, for the top nodes.
CREATE TABLE node_hour (
	hour_us BIGINT NOT NULL,
	node BLOB NOT NULL,
	relayed INTEGER NOT NULL,
	adverts INTEGER NOT NULL,
	advert_observers INTEGER NOT NULL,
	PRIMARY KEY (hour_us, node)
);

-- Each UTC day's figures, recorded just after it ends, which outlive the data
-- they were counted from: the nodes and observers active, the packets first
-- heard, the times they were heard and the messages read.
CREATE TABLE daily_snapshot (
	day_us BIGINT NOT NULL,
	node_count INTEGER NOT NULL,
	observer_count INTEGER NOT NULL,
	packet_count INTEGER NOT NULL,
	sighting_count INTEGER NOT NULL,
	message_count INTEGER NOT NULL,
	captured_at_us BIGINT NOT NULL,
	PRIMARY KEY (day_us)
);

-- An observer: a node that publishes what it hears. What it says of itself in
-- its status is kept as it says it, and is nobody's word but its own.
CREATE TABLE observer (
	node_id INTEGER NOT NULL,
	region TEXT NOT NULL,
	name TEXT,
	lat REAL,
	lon REAL,
	model TEXT,
	firmware_version TEXT,
	client_version TEXT,
	freq_mhz REAL,
	bw_khz REAL,
	sf SMALLINT,
	cr SMALLINT,
	repeat BOOLEAN,
	first_seen_us BIGINT NOT NULL,
	last_status_us BIGINT,
	last_packet_us BIGINT,
	offline_us BIGINT,
	PRIMARY KEY (node_id),
	FOREIGN KEY (node_id) REFERENCES node (id)
);

-- What observers report of themselves over time, a sample every so often. The
-- counters are since the observer started, so a restart shows as uptime going
-- down. What only some firmwares report goes in `extra`, as JSON.
CREATE TABLE observer_stats (
	node_id INTEGER NOT NULL,
	time_us BIGINT NOT NULL,
	uptime_secs BIGINT,
	battery_mv INTEGER,
	noise_floor SMALLINT,
	tx_air_secs BIGINT,
	rx_air_secs BIGINT,
	recv_errors BIGINT,
	errors INTEGER,
	queue_len INTEGER,
	extra TEXT,
	PRIMARY KEY (node_id, time_us),
	FOREIGN KEY (node_id) REFERENCES observer (node_id)
);
CREATE INDEX idx_observer_stats_time_us ON observer_stats (time_us);

-- The group channels read: Public, those configured, and the hashtag channels
-- found by name. `hash` is the byte a packet names its channel by, the first of
-- a SHA-256 of the key.
CREATE TABLE channel (
	id INTEGER NOT NULL,
	name TEXT NOT NULL,
	key BLOB NOT NULL,
	hash SMALLINT NOT NULL,
	source TEXT NOT NULL,
	hidden BOOLEAN NOT NULL DEFAULT 0,
	first_seen_us BIGINT NOT NULL,
	PRIMARY KEY (id)
);
CREATE UNIQUE INDEX idx_channel_name ON channel (name);
CREATE INDEX idx_channel_hash ON channel (hash);

-- The messages of the group channels read. Who sent one is only what its text
-- says before the colon: anybody with the channel's key can write any name.
CREATE TABLE text_message (
	packet_id BIGINT NOT NULL,
	channel_id INTEGER NOT NULL,
	time_us BIGINT NOT NULL,
	sent_ts BIGINT,
	sender_name TEXT,
	text TEXT NOT NULL,
	PRIMARY KEY (packet_id),
	FOREIGN KEY (packet_id) REFERENCES packet (id),
	FOREIGN KEY (channel_id) REFERENCES channel (id)
);
CREATE INDEX idx_text_message_time_us ON text_message (time_us);
CREATE INDEX idx_text_message_channel_id_time_us ON text_message (channel_id, time_us);

-- The words in the texts and the names they are sent under, three characters
-- at a time, so that any piece of either three characters or longer is found
-- without reading every message, in any alphabet's case. The index holds no
-- copy of them: it reads them from text_message, which the triggers keep it in
-- step with.
CREATE VIRTUAL TABLE text_message_fts USING fts5 (
	text, sender_name, content = 'text_message', content_rowid = 'packet_id', tokenize = 'trigram'
);
CREATE TRIGGER text_message_fts_insert AFTER INSERT ON text_message
BEGIN
	INSERT INTO text_message_fts (rowid, text, sender_name)
	VALUES (new.packet_id, new.text, new.sender_name);
END;
CREATE TRIGGER text_message_fts_delete AFTER DELETE ON text_message
BEGIN
	INSERT INTO text_message_fts (text_message_fts, rowid, text, sender_name)
	VALUES ('delete', old.packet_id, old.text, old.sender_name);
END;

-- Each run of a daily job: when it started and ended, how it went, and its
-- own details as JSON. Only a bounded number of runs is kept for each job.
CREATE TABLE job_run (
	id INTEGER NOT NULL,
	job TEXT NOT NULL,
	status TEXT NOT NULL,
	started_us BIGINT NOT NULL,
	finished_us BIGINT,
	details TEXT,
	error TEXT,
	PRIMARY KEY (id)
);
CREATE INDEX idx_job_run_job_started_us ON job_run (job, started_us DESC);
