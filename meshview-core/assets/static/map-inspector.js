/* The node inspector of Home and the map, from the map's nodes and the API. */
(() => {
    const byId = id => document.getElementById(id);
    const panel = byId('mesh-node-panel');
    // Home stacks the node list under the map below 1200px; there it starts folded.
    const STACKED = matchMedia('(max-width: 1199px)');
    const listToggle = byId('node-panel-toggle');
    const listBody = byId('mesh-node-browser-body');
    function setNodeListOpen(open) {
        if (!listToggle || !listBody) return;
        listToggle.setAttribute('aria-expanded', String(open));
        listBody.hidden = !open;
    }
    // It folds on any screen: beside the map it starts open, under it folded.
    function syncNodeListLayout() {
        if (!listToggle) return;
        setNodeListOpen(!STACKED.matches);
    }
    // Over the map, the list folds away to its search, as this browser left
    // it; it shows while a search has text, and the inspector while a node is
    // chosen.
    const WIDE = matchMedia('(min-width: 1200px)');
    const FOLD_KEY = 'meshview-home-nodes-folded';
    const foldButton = byId('node-panel-fold');
    let listFolded = false;
    try { listFolded = localStorage.getItem(FOLD_KEY) === '1'; } catch {}
    window.syncNodePanelFold = () => {
        if (!foldButton) return;
        const inspecting = !byId('mesh-node-inspector').hidden;
        const searching = byId('node-search').value.trim() !== '';
        const shut = WIDE.matches && listFolded && !inspecting && !searching;
        panel.classList.toggle('is-folded', shut);
        foldButton.setAttribute('aria-expanded', String(!shut));
        const label = MeshI18n.t(shut ? "Show the node list" : "Hide the node list");
        foldButton.title = label;
        foldButton.setAttribute('aria-label', label);
    };
    if (foldButton) {
        foldButton.addEventListener('click', () => {
            listFolded = !panel.classList.contains('is-folded');
            // Shown for a search, folding it away clears the search.
            if (listFolded && byId('node-search').value) {
                byId('node-search').value = '';
                window.renderNodeExplorer?.();
            }
            try { listFolded ? localStorage.setItem(FOLD_KEY, '1') : localStorage.removeItem(FOLD_KEY); } catch {}
            syncNodePanelFold();
        });
        byId('node-search').addEventListener('input', () => syncNodePanelFold());
        WIDE.addEventListener('change', () => syncNodePanelFold());
        syncNodePanelFold();
    }
    if (listToggle) {
        listToggle.addEventListener('click', () => {
            const open = listBody.hidden;
            setNodeListOpen(open);
            if (open) byId('node-search')?.focus({preventScroll:true});
        });
        STACKED.addEventListener('change', syncNodeListLayout);
        syncNodeListLayout();
    }

    const dateText = us => us ? new Date(Number(us) / 1000).toLocaleString(MeshI18n.language) : MeshI18n.t("Unknown time");
    const timeText = us => us ? new Date(Number(us) / 1000).toLocaleTimeString(MeshI18n.language, {hour:'2-digit', minute:'2-digit', hour12:false}) : '—';
    const yesNo = value => value ? MeshI18n.t("Yes") : MeshI18n.t("No");

    // A node's facts: what it is, whether it observes, when last heard, where.
    function fillFacts(container, node, compact = false) {
        container.replaceChildren();
        const location = isInvalidCoord(node)
            ? MeshI18n.t("No reported position")
            : `${node.lat.toFixed(5)}, ${node.long.toFixed(5)}`;
        for (const [label, value, data] of [
            // The card's heading says its type already.
            ...(compact ? [] : [[MeshI18n.t("Type"), typeName(node.type)]]),
            [MeshI18n.t("Observer"), yesNo(node.is_observer)],
            [MeshI18n.t("Last seen"), dateText(node.last_seen_us), !!node.last_seen_us],
            ...(compact ? [] : [[MeshI18n.t("Location"), location, !isInvalidCoord(node)]]),
        ]) {
            const dt = document.createElement('dt'); dt.textContent = label;
            const dd = document.createElement('dd'); dd.textContent = value;
            // Figures, in mono in the technical style.
            if (data) dd.className = 'is-data';
            container.append(dt, dd);
        }
    }

    // The map page: a card over the map, from the node as the map has it.
    const closeButton = byId('map-panel-close');
    if (closeButton) {
        let returnFocus = null;
        const close = () => {
            panel.hidden = true;
            window.clearMapSelection?.();
            (returnFocus?.isConnected ? returnFocus : byId('map')).focus({preventScroll:true});
        };
        closeButton.addEventListener('click', close);
        document.addEventListener('keydown', event => {
            if (event.key === 'Escape' && !panel.hidden) {
                event.preventDefault();
                close();
            }
        });
        window.openMapNodeInspector = node => {
            if (panel.hidden) returnFocus = document.activeElement;
            const link = byId('inspector-node-link');
            link.textContent = node.name || node.key.slice(0, 8);
            link.href = `/node/${encodeURIComponent(node.key)}`;
            byId('inspector-name').textContent = typeName(node.type);
            byId('inspector-node-meta').textContent = node.key.slice(0, 16);
            fillFacts(byId('inspector-facts'), node, true);
            panel.hidden = false;
            // Focus goes to the card, for the keyboard, without the ring a click does not need.
            closeButton.focus({preventScroll:true, focusVisible:false});
        };
        L.DomEvent.disableClickPropagation(panel);
        L.DomEvent.disableScrollPropagation(panel);
        return;
    }

    // Home: the panel beside the map, with what an observer says of itself and
    // the node's latest packets.
    let nodeRequest = null;
    let inspectedKey = null;

    async function fetchJson(url, signal) {
        const response = await fetch(url, {signal});
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        return response.json();
    }
    function note(container, text, loading = false) {
        const p = document.createElement('p');
        p.className = 'mesh-inspector-note'; p.textContent = text;
        p.classList.toggle('is-loading', loading);
        container.replaceChildren(p);
    }
    function heading(node) {
        byId('inspector-name').textContent = node.name || node.key.slice(0, 8);
        const meta = byId('inspector-node-meta'); meta.replaceChildren();
        const dot = document.createElement('span');
        dot.className = 'map-filter-dot';
        dot.style.setProperty('--chip-color', typeColor(node.type));
        dot.style.display = 'inline-block';
        dot.style.marginRight = '6px';
        const key = document.createElement('span'); key.className = 'is-data'; key.textContent = node.key.slice(0, 16);
        meta.append(dot, typeName(node.type), ' · ', key);
        fillFacts(byId('inspector-facts'), node);
    }

    // An observer's latest sample: its battery, its noise floor and how long
    // it has been up.
    function showStats(sample) {
        const container = byId('inspector-telemetry');
        const days = Math.floor((sample.uptime_secs || 0) / 86400);
        const hours = Math.floor(((sample.uptime_secs || 0) % 86400) / 3600);
        const values = [
            [MeshI18n.t("Voltage"), sample.battery_mv ? `${(sample.battery_mv / 1000).toFixed(2)} V` : null, 'battery-2'],
            [MeshI18n.t("Noise floor"), sample.noise_floor != null ? `${sample.noise_floor} dBm` : null, 'antenna'],
            [MeshI18n.t("Uptime"), sample.uptime_secs != null ? `${days} d ${hours} h` : null, 'clock'],
        ].filter(([, value]) => value !== null);
        if (!values.length) { note(container, MeshI18n.t("No figures in its latest report.")); return; }
        const grid = document.createElement('div'); grid.className = 'mesh-inspector-telemetry';
        for (const [label, value, icon] of values) {
            const cell = document.createElement('div');
            const span = document.createElement('span');
            const mark = document.createElement('span'); mark.className = `ti ti-${icon}`; mark.setAttribute('aria-hidden', 'true');
            span.append(mark, label);
            const strong = document.createElement('strong'); strong.textContent = value;
            cell.append(span, strong); grid.append(cell);
        }
        const stamp = document.createElement('p'); stamp.className = 'mesh-inspector-note';
        stamp.textContent = MeshI18n.t("Reported {time}", {time: dateText(sample.time_us)});
        container.replaceChildren(grid, stamp);
    }

    function showRecent(packets) {
        const container = byId('inspector-recent');
        if (!packets.length) { note(container, MeshI18n.t("No recent packets found.")); return; }
        container.replaceChildren();
        for (const packet of packets) {
            const item = document.createElement('a');
            item.href = `/packet/${encodeURIComponent(packet.id)}`;
            item.className = 'mesh-inspector-packet';
            const top = document.createElement('span'); top.className = 'mesh-inspector-packet-top';
            top.insertAdjacentHTML('beforeend', typeTag(packet.type));
            const id = document.createElement('span'); id.className = 'mesh-inspector-packet-peer is-data';
            id.textContent = packet.id;
            const time = document.createElement('span'); time.className = 'mesh-inspector-packet-time';
            time.textContent = timeText(packet.first_seen_us);
            time.title = dateText(packet.first_seen_us);
            top.append(id, time);
            const preview = document.createElement('small');
            preview.innerHTML = what(packet);
            item.append(top, preview);
            container.append(item);
        }
    }

    window.openMapNodeInspector = async (node, force = false) => {
        const key = node.key;
        if (!force && inspectedKey === key && !byId('mesh-node-inspector').hidden) return;
        nodeRequest?.abort();
        const request = new AbortController(); nodeRequest = request;
        inspectedKey = key;
        byId('mesh-node-browser').hidden = true;
        byId('mesh-node-inspector').hidden = false;
        syncNodePanelFold();
        byId('inspector-node-link').href = `/node/${encodeURIComponent(key)}`;
        byId('inspector-radio-link').href = `/radio/${encodeURIComponent(key)}`;
        heading(node);
        // An observer's own figures, and the packets it heard; another node's
        // own packets, which are its adverts.
        byId('inspector-telemetry-title').hidden = !node.is_observer;
        byId('inspector-telemetry').hidden = !node.is_observer;
        byId('inspector-recent-title').textContent = node.is_observer
            ? MeshI18n.t("Recent packets heard") : MeshI18n.t("Recent packets sent");
        if (node.is_observer) note(byId('inspector-telemetry'), MeshI18n.t("Loading figures…"), true);
        note(byId('inspector-recent'), MeshI18n.t("Loading recent packets…"), true);
        if (STACKED.matches) byId('mesh-node-inspector').scrollIntoView({block:'nearest'});
        const base = `/api/v1/nodes/${encodeURIComponent(key)}`;
        const since = (Date.now() - 86400000) * 1000;
        await Promise.all([
            node.is_observer && fetchJson(`${base}/stats?since=${since}`, request.signal).then(data => {
                if (request.signal.aborted) return;
                const latest = (data.stats || []).at(-1);
                if (latest) showStats(latest);
                else note(byId('inspector-telemetry'), MeshI18n.t("No report in the last day."));
            }).catch(error => {
                if (error.name !== 'AbortError') note(byId('inspector-telemetry'), MeshI18n.t("Figures unavailable. Use Refresh data to retry."));
            }),
            fetchJson(`/api/v1/packets?${node.is_observer ? 'observer' : 'from'}=${encodeURIComponent(key)}&limit=8`, request.signal).then(data => {
                if (request.signal.aborted) return;
                showRecent(data.packets || []);
            }).catch(error => {
                if (error.name !== 'AbortError') note(byId('inspector-recent'), MeshI18n.t("Recent packets unavailable. Use Refresh data to retry."));
            }),
        ]);
    };
    // Inspector heading auto-hide while the inspector's own scroll moves (wide screens).
    {
        const inspector = byId('mesh-node-inspector');
        const head = inspector.querySelector('.mesh-panel-title');
        let lastY = inspector.scrollTop, frame = 0;
        const update = () => {
            const y = inspector.scrollTop;
            if (y <= head.offsetHeight || head.contains(document.activeElement)) {
                head.classList.remove('is-hidden'); lastY = y; return;
            }
            if (Math.abs(y - lastY) < 6) return;
            head.classList.toggle('is-hidden', y > lastY);
            lastY = y;
        };
        inspector.addEventListener('scroll', () => {
            cancelAnimationFrame(frame);
            frame = requestAnimationFrame(update);
        }, {passive: true});
        head.addEventListener('focusin', () => head.classList.remove('is-hidden'));
    }
    byId('inspector-refresh').addEventListener('click', () => {
        const node = inspectedKey && nodeMap.get(inspectedKey);
        if (node) openMapNodeInspector(node, true);
    });
    byId('inspector-back').addEventListener('click', () => {
        nodeRequest?.abort(); inspectedKey = null;
        window.clearMapSelection?.();
        byId('mesh-node-inspector').hidden = true;
        byId('mesh-node-browser').hidden = false;
        setNodeListOpen(true);
        syncNodePanelFold();
        byId('node-search').focus({preventScroll:true});
    });
})();
