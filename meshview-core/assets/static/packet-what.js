/* What a packet is and says, for the tables that list packets: its type, with
   a colour each, and as much as can be read of it, as one line of HTML. */
const TYPE_COLORS = {
    ADVERT: "#245ea8",
    GRP_TXT: "#18a058",
    GRP_DATA: "#4f9d69",
    TXT_MSG: "#e07012",
    REQ: "#7a4cc8",
    RESPONSE: "#9b6fd9",
    ANON_REQ: "#b38600",
    ACK: "#6e6e6e",
    PATH: "#12858b",
    TRACE: "#cf3d7e",
    MULTIPART: "#8a1d51",
    CONTROL: "#765800",
    RAW_CUSTOM: "#4b2a8a",
};
const TYPES = Object.keys(TYPE_COLORS);

function typeTag(type) {
    const color = TYPE_COLORS[type] || "#6c757d";
    return `<span class="port-tag" style="--port-color:${color}">${escapeHtml(type)}</span>`;
}

// What a packet says, as far as it can be read.
const NODE_TYPES = {
    chat: "Companion",
    repeater: "Repeater",
    room: "Room server",
    sensor: "Sensor",
    // ADV_TYPE_NONE: an advert that says no type, or one the firmware has no
    // name for.
    none: "Unknown",
};

function shortKey(hex) {
    return hex ? hex.slice(0, 8) : "";
}

// The longest route a trace can follow, as long as a path can grow
// (MAX_PATH_SIZE); a longer one is no route at all.
const TRACE_MAX_HOPS = 64;

// The way to a trace's route, drawn whole: an icon beside its type, as
// Meshview has for a traceroute, when it is a route.
function traceLink(pkt) {
    if (!(pkt.decoded?.route?.length <= TRACE_MAX_HOPS)) return "";
    return ` <a class="inline-link" href="/trace/${encodeURIComponent(pkt.id)}" title="${MeshI18n.h("View trace")}" aria-label="${MeshI18n.h("View trace")}"><span class="ti ti-route" aria-hidden="true"></span></a>`;
}

function what(pkt) {
    const d = pkt.decoded || {};
    switch (pkt.type) {
    case "ADVERT":
        if (!d.verified) {
            return `<span class="what-muted">${MeshI18n.h("Advert whose signature does not hold")}</span>`;
        }
        return `<a href="/node/${encodeURIComponent(d.node.public_key)}">${escapeHtml(d.node.name || shortKey(d.node.public_key))}</a>
                <span class="what-muted">· ${MeshI18n.h(NODE_TYPES[d.node.type] || d.node.type)}</span>`;
    case "GRP_TXT":
    case "GRP_DATA":
        if (d.text != null) {
            const sender = d.sender ? `<strong>${escapeHtml(d.sender)}</strong>: ` : "";
            return `<span class="what-channel">${escapeHtml(d.channel)}</span> · ${sender}${escapeHtml(d.text)}`;
        }
        return `<span class="what-muted">${MeshI18n.h("Channel")}</span> <span class="what-hash">${escapeHtml(d.channel_hash || "?")}</span>`;
    case "TXT_MSG":
    case "REQ":
    case "RESPONSE":
    case "PATH":
        if (!d.src_hash) break;
        return `<span class="what-hash">${escapeHtml(d.src_hash)} → ${escapeHtml(d.dest_hash)}</span>
                <span class="what-muted">· ${MeshI18n.h("encrypted")}</span>`;
    case "ANON_REQ":
        if (!d.sender) break;
        return `<span class="what-hash">${escapeHtml(shortKey(d.sender))} → ${escapeHtml(d.dest_hash)}</span>
                <span class="what-muted">· ${MeshI18n.h("encrypted")}</span>`;
    case "ACK":
        if (!d.crc) break;
        return `<span class="what-muted">${MeshI18n.h("Acknowledges")}</span> <span class="what-hash">${escapeHtml(d.crc)}</span>`;
    case "CONTROL":
        if (d.discover === "request") {
            const types = (d.types || []).map(type => MeshI18n.h(NODE_TYPES[type] || type)).join(", ");
            return `<span class="what-muted">${MeshI18n.h("Discovery request")}</span>${types ? ` · ${types}` : ""}`;
        }
        if (d.discover === "response") {
            const key = d.node.public_key;
            // Only a whole key names a node; a prefix may be several.
            const who = key.length === 64
                ? `<a href="/node/${encodeURIComponent(key)}">${escapeHtml(d.node.name || shortKey(key))}</a>`
                : `<span class="what-hash">${escapeHtml(shortKey(key))}</span>`;
            const snr = Number(d.snr).toLocaleString(MeshI18n.language, {maximumFractionDigits: 2});
            return `${who} <span class="what-muted">· ${MeshI18n.h(NODE_TYPES[d.node.type] || d.node.type)}
                · ${MeshI18n.h("heard the request at {snr} dB", {snr})}</span>`;
        }
        break;
    case "TRACE":
        if (!d.route) break;
        return `<span class="what-hash">${d.route.map(escapeHtml).join(" → ") || "—"}</span>`;
    }
    return `<span class="what-muted">—</span>`;
}
