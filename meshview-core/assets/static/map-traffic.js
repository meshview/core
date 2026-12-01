/* Home's live traffic, as the firehose lists it; it shares the map's polling. */
(() => {
    const byId = id => document.getElementById(id);
    const packetHistory = new Map();
    const expandedPackets = new Set();
    const displayedPackets = new Set();
    const packetArrivals = new Map();
    let trafficLoaded = false;
    let paused = false;
    let trafficState = 'loading';
    const packetTime = packet => Number(packet.first_seen_us) || 0;
    const dateText = us => us ? new Date(Number(us) / 1000).toLocaleString(MeshI18n.language) : MeshI18n.t("Unknown time");

    for (const type of TYPES) byId('map-traffic-type').add(new Option(type, type));

    // Folded, the table waits: its packets keep coming, for the map's sake,
    // and it is drawn as it opens, those that came meanwhile without the cue
    // of a new one.
    const folded = () => byId('mesh-traffic').classList.contains('is-folded');
    function renderTraffic(quiet = false) {
        if (folded()) return;
        const list = byId('map-traffic-list');
        const body = byId('map-traffic-body');
        const scrollTop = list.scrollTop;
        const focusedRow = document.activeElement?.closest('.mesh-traffic-row');
        const focusedId = focusedRow?.dataset.packetId;
        const focusedControl = document.activeElement?.dataset.trafficFocus;
        body.replaceChildren();
        const type = byId('map-traffic-type').value;
        const packets = [...packetHistory.values()].sort((a, b) => packetTime(b) - packetTime(a))
            .slice(0, 30).filter(packet => !type || packet.type === type);
        if (!packets.length) {
            const row = document.createElement('tr'); const cell = document.createElement('td');
            cell.colSpan = 4; cell.className = 'mesh-empty';
            cell.textContent = trafficState === 'error' ? MeshI18n.t("Unable to load traffic. Use Refresh to try again.") :
                type ? MeshI18n.t("No packets of this type in the latest sample.") : MeshI18n.t("No packets received yet.");
            row.append(cell); body.append(row);
        }
        for (const packet of packets) {
            const id = packet.id;
            const row = document.createElement('tr'); row.className = 'mesh-traffic-row'; row.dataset.packetId = id;
            const time = document.createElement('td'); time.className = 'mesh-traffic-time c-time';
            time.textContent = packet.first_seen_us
                ? new Date(Number(packet.first_seen_us) / 1000).toLocaleTimeString(MeshI18n.language, {hour:'2-digit', minute:'2-digit', second:'2-digit', hour12:false})
                : '—';
            time.title = dateText(packet.first_seen_us);
            const packetCell = document.createElement('td'); packetCell.className = 'c-id';
            const toggle = document.createElement('button'); toggle.type = 'button'; toggle.className = 'mesh-traffic-toggle packet-toggle';
            toggle.dataset.trafficFocus = 'toggle';
            toggle.setAttribute('aria-label', MeshI18n.t("Toggle details for packet {id}", {id}));
            toggle.setAttribute('aria-expanded', String(expandedPackets.has(id)));
            toggle.innerHTML = '<span class="ti ti-chevron-right" aria-hidden="true"></span>';
            const details = document.createElement('a'); details.href = `/packet/${encodeURIComponent(id)}`;
            details.dataset.trafficFocus = 'details'; details.title = MeshI18n.t("View packet details");
            details.textContent = id;
            packetCell.append(toggle, details);
            const says = document.createElement('td'); says.className = 'c-what';
            says.innerHTML = what(packet);
            const kind = document.createElement('td'); kind.className = 'c-type';
            kind.innerHTML = typeTag(packet.type);
            row.append(time, packetCell, says, kind);
            const payloadRow = document.createElement('tr'); payloadRow.className = 'mesh-traffic-payload';
            payloadRow.hidden = !expandedPackets.has(id);
            const payloadCell = document.createElement('td'); payloadCell.colSpan = 4;
            const payload = document.createElement('pre'); payload.textContent = JSON.stringify(packet.decoded ?? {}, null, 2);
            payloadCell.append(payload); payloadRow.append(payloadCell);
            toggle.addEventListener('click', () => {
                if (expandedPackets.has(id)) expandedPackets.delete(id); else expandedPackets.add(id);
                payloadRow.hidden = !expandedPackets.has(id);
                toggle.setAttribute('aria-expanded', String(!payloadRow.hidden));
            });
            body.append(row, payloadRow);
            if (!displayedPackets.has(id)) {
                displayedPackets.add(id);
                if (!quiet) packetArrivals.set(id, Date.now());
            }
            if (packetArrivals.has(id)) markNewPacketArrival(row, packetArrivals.get(id));
        }
        list.scrollTop = scrollTop;
        if (focusedId && focusedControl) {
            const row = [...body.children].find(row => row.dataset.packetId === focusedId);
            [...(row?.querySelectorAll('[data-traffic-focus]') || [])]
                .find(el => el.dataset.trafficFocus === focusedControl)?.focus({preventScroll:true});
        }
    }
    // Same states as the traffic page: amber when the newest packet is over 15 minutes old.
    const STALE_AFTER_MS = 15 * 60 * 1000;
    function renderTrafficStatus() {
        const el = byId('map-traffic-status');
        const newest = Math.max(0, ...[...packetHistory.values()].map(packetTime));
        let state = 'live';
        let text = MeshI18n.t("Live");
        if (paused) { state = 'paused'; text = MeshI18n.t("Paused"); }
        else if (trafficState === 'error') { state = 'offline'; text = MeshI18n.t("Connection lost"); }
        else if (trafficState === 'loading') { state = 'loading'; text = MeshI18n.t("Loading packets…"); }
        else if (mapInterval <= 0) { state = 'paused'; text = MeshI18n.t("Snapshot · auto-refresh off"); }
        else if (newest && Date.now() - newest / 1000 > STALE_AFTER_MS) { state = 'stale'; text = MeshI18n.t("No recent packets"); }
        el.dataset.state = state;
        el.textContent = text;
        el.title = newest ? MeshI18n.t("Last packet: {time}", {time: dateText(newest)}) : '';
    }
    document.addEventListener('mesh:traffic-fold', event => {
        if (!event.detail && !paused) renderTraffic(true);
    });
    document.addEventListener('mesh:traffic-status', event => {
        trafficState = event.detail; renderTrafficStatus();
        if (!paused && !packetHistory.size) renderTraffic();
    });
    document.addEventListener('mesh:packets', event => {
        let added = false;
        for (const packet of event.detail) {
            if (!packetHistory.has(packet.id)) added = true;
            // A packet seen again comes with its latest figures.
            packetHistory.set(packet.id, packet);
            if (!trafficLoaded) displayedPackets.add(packet.id);
        }
        trafficLoaded = true;
        if (packetHistory.size > 30) {
            const sorted = [...packetHistory.values()].sort((a, b) => packetTime(b) - packetTime(a));
            for (const packet of sorted.slice(30)) {
                packetHistory.delete(packet.id); expandedPackets.delete(packet.id);
                displayedPackets.delete(packet.id); packetArrivals.delete(packet.id);
            }
        }
        if (!paused && added) renderTraffic();
        renderTrafficStatus();
    });
    byId('map-traffic-type').addEventListener('change', () => renderTraffic());
    byId('map-traffic-pause').addEventListener('click', () => {
        paused = !paused;
        byId('map-traffic-pause').textContent = paused ? MeshI18n.t("Resume feed") : MeshI18n.t("Pause feed");
        byId('map-traffic-pause').setAttribute('aria-pressed', String(paused));
        if (!paused) renderTraffic();
        renderTrafficStatus();
    });
    byId('map-traffic-refresh').addEventListener('click', () => fetchLatestPacket());
})();
