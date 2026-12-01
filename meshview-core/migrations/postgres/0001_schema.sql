-- The schema, from nothing; see the SQLite migration of the same number for
-- what each table is. The differences are PostgreSQL's types: BYTEA for bytes,
-- DOUBLE PRECISION for coordinates and signal (REAL would give 11.2 back as
-- 11.199999809), real booleans, and pg_trgm for searching the texts.

CREATE TABLE packet (
	id BIGINT NOT NULL,
	payload_type SMALLINT NOT NULL,
	route_type SMALLINT NOT NULL,
	payload_version SMALLINT NOT NULL,
	raw BYTEA NOT NULL,
	first_seen_us BIGINT NOT NULL,
	from_node_id BIGINT,
	PRIMARY KEY (id)
);
CREATE INDEX idx_packet_first_seen_us ON packet (first_seen_us);
CREATE INDEX idx_packet_payload_type_first_seen_us ON packet (payload_type, first_seen_us);
CREATE INDEX idx_packet_from_node_id_first_seen_us ON packet (from_node_id, first_seen_us);

CREATE TABLE node (
	id BIGSERIAL NOT NULL,
	public_key BYTEA NOT NULL,
	node_type SMALLINT,
	name TEXT,
	lat DOUBLE PRECISION,
	lon DOUBLE PRECISION,
	advert_ts BIGINT,
	advert_packet_id BIGINT,
	first_seen_us BIGINT NOT NULL,
	last_advert_us BIGINT,
	PRIMARY KEY (id)
);
-- BYTEA compares byte by byte, as SQLite's BLOB: a prefix is a range here too.
CREATE UNIQUE INDEX idx_node_public_key ON node (public_key);
CREATE INDEX idx_node_last_advert_us ON node (last_advert_us);
CREATE INDEX idx_node_name ON node (lower(name));
-- For the cleanup, which keeps the advert each node was last taken from.
CREATE INDEX idx_node_advert_packet_id ON node (advert_packet_id);

CREATE TABLE packet_seen (
	packet_id BIGINT NOT NULL REFERENCES packet (id),
	observer_id BIGINT NOT NULL REFERENCES node (id),
	rx_time_us BIGINT NOT NULL,
	path BYTEA NOT NULL,
	path_hash_size SMALLINT NOT NULL,
	snr DOUBLE PRECISION,
	rssi INTEGER,
	score INTEGER,
	PRIMARY KEY (packet_id, observer_id, rx_time_us)
);
CREATE INDEX idx_packet_seen_packet_id ON packet_seen (packet_id);
CREATE INDEX idx_packet_seen_observer_id_rx_time_us ON packet_seen (observer_id, rx_time_us);

CREATE TABLE link_hour (
	from_hop BYTEA NOT NULL,
	to_hop BYTEA NOT NULL,
	hour_us BIGINT NOT NULL,
	packets INTEGER NOT NULL,
	snr_sum DOUBLE PRECISION NOT NULL,
	snr_count INTEGER NOT NULL,
	snr_max DOUBLE PRECISION,
	last_us BIGINT NOT NULL,
	PRIMARY KEY (from_hop, hour_us, to_hop)
);
CREATE INDEX idx_link_hour_to_hop_hour_us ON link_hour (to_hop, hour_us);
CREATE INDEX idx_link_hour_hour_us ON link_hour (hour_us);

CREATE TABLE packet_hour (
	hour_us BIGINT NOT NULL,
	payload_type SMALLINT NOT NULL,
	route_type SMALLINT NOT NULL,
	packets INTEGER NOT NULL,
	sightings INTEGER NOT NULL,
	PRIMARY KEY (hour_us, payload_type, route_type)
);

CREATE TABLE path_hour (
	hour_us BIGINT NOT NULL,
	hash_size SMALLINT NOT NULL,
	hops SMALLINT NOT NULL,
	sightings INTEGER NOT NULL,
	PRIMARY KEY (hour_us, hash_size, hops)
);

CREATE TABLE node_hour (
	hour_us BIGINT NOT NULL,
	node BYTEA NOT NULL,
	relayed INTEGER NOT NULL,
	adverts INTEGER NOT NULL,
	advert_observers INTEGER NOT NULL,
	PRIMARY KEY (hour_us, node)
);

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

CREATE TABLE observer (
	node_id BIGINT NOT NULL REFERENCES node (id),
	region TEXT NOT NULL,
	name TEXT,
	lat DOUBLE PRECISION,
	lon DOUBLE PRECISION,
	model TEXT,
	firmware_version TEXT,
	client_version TEXT,
	freq_mhz DOUBLE PRECISION,
	bw_khz DOUBLE PRECISION,
	sf SMALLINT,
	cr SMALLINT,
	repeat BOOLEAN,
	first_seen_us BIGINT NOT NULL,
	last_status_us BIGINT,
	last_packet_us BIGINT,
	offline_us BIGINT,
	PRIMARY KEY (node_id)
);

CREATE TABLE observer_stats (
	node_id BIGINT NOT NULL REFERENCES observer (node_id),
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
	PRIMARY KEY (node_id, time_us)
);
CREATE INDEX idx_observer_stats_time_us ON observer_stats (time_us);

CREATE TABLE channel (
	id BIGSERIAL NOT NULL,
	name TEXT NOT NULL,
	key BYTEA NOT NULL,
	hash SMALLINT NOT NULL,
	source TEXT NOT NULL,
	hidden BOOLEAN NOT NULL DEFAULT false,
	first_seen_us BIGINT NOT NULL,
	PRIMARY KEY (id)
);
CREATE UNIQUE INDEX idx_channel_name ON channel (name);
CREATE INDEX idx_channel_hash ON channel (hash);

CREATE TABLE text_message (
	packet_id BIGINT NOT NULL REFERENCES packet (id),
	channel_id BIGINT NOT NULL REFERENCES channel (id),
	time_us BIGINT NOT NULL,
	sent_ts BIGINT,
	sender_name TEXT,
	text TEXT NOT NULL,
	PRIMARY KEY (packet_id)
);
CREATE INDEX idx_text_message_time_us ON text_message (time_us DESC);
CREATE INDEX idx_text_message_channel_id_time_us ON text_message (channel_id, time_us DESC);

-- Any piece of a text, by its trigrams. pg_trgm comes with PostgreSQL, and
-- since PostgreSQL 13 the owner of a database can add it without being a
-- superuser.
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE INDEX idx_text_message_text ON text_message USING gin (text gin_trgm_ops);
CREATE INDEX idx_text_message_sender_name ON text_message USING gin (sender_name gin_trgm_ops);

CREATE TABLE job_run (
	id BIGSERIAL NOT NULL,
	job TEXT NOT NULL,
	status TEXT NOT NULL,
	started_us BIGINT NOT NULL,
	finished_us BIGINT,
	details TEXT,
	error TEXT,
	PRIMARY KEY (id)
);
CREATE INDEX idx_job_run_job_started_us ON job_run (job, started_us DESC);
