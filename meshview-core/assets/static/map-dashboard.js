/* Home's figures and node list, from the map's own nodes and markers. */
function initializeNodeExplorer() {
    const activeSince = Date.now() - 24 * 60 * 60 * 1000;
    const count = value => value.toLocaleString(MeshI18n.language);
    if (document.getElementById('metric-nodes')) {
        document.getElementById('metric-nodes').textContent = count(nodes.length);
        document.getElementById('metric-active').textContent = count(nodes.filter(n => n.last_seen_us / 1000 >= activeSince).length);
        document.getElementById('metric-observers').textContent = count(nodes.filter(n => n.is_observer).length);
    }
    renderNodeExplorer();
}

function renderNodeExplorer() {
    const search = document.getElementById('node-search');
    if (!search) return;
    const query = search.value.trim().toLowerCase();
    const matches = nodes.filter(n => `${n.name} ${n.key}`.toLowerCase().includes(query));
    matches.sort((a, b) => (b.last_seen_us || 0) - (a.last_seen_us || 0));
    const list = document.getElementById('mesh-node-list');
    list.replaceChildren();
    document.querySelectorAll('.node-result-count').forEach(count => { count.textContent = matches.length; });
    if (!matches.length) {
        const empty = document.createElement('p');
        empty.className = 'mesh-empty';
        empty.textContent = query ? MeshI18n.t("No nodes match your search.") : MeshI18n.t("No nodes seen in the last 3 days.");
        list.append(empty);
    }
    for (const node of matches) {
        const row = document.createElement('button');
        row.type = 'button';
        row.className = 'mesh-node-row';
        const active = node.last_seen_us / 1000 >= Date.now() - 86400000;
        const copy = document.createElement('span');
        copy.className = 'mesh-node-copy';
        const name = document.createElement('strong');
        name.textContent = node.name || node.key.slice(0, 8);
        const small = document.createElement('small');
        const dot = document.createElement('span');
        dot.className = 'map-filter-dot';
        dot.style.setProperty('--chip-color', typeColor(node.type));
        dot.style.display = 'inline-block';
        dot.style.marginRight = '6px';
        small.append(dot, `${typeName(node.type)} · ${active ? MeshI18n.t("Seen within 24h") : MeshI18n.t("Seen within 3 days")}`);
        copy.append(name, small);
        const where = document.createElement('span');
        where.className = 'mesh-node-role';
        where.textContent = markerById[node.key] ? '↗' : MeshI18n.t("No position");
        row.append(copy, where);
        row.addEventListener('click', () => {
            const marker = markerById[node.key];
            if (!marker) {
                openMapNodeInspector(node);
                return;
            }
            // Selecting a search result also reveals it if a saved filter hid it.
            nodeLayer.addTo(map);
            nodeLayer.addLayer(marker);
            meshCenterOn(marker.getLatLng(), Math.max(map.getZoom(), 12));
            // The node chosen, as a click on its dot alone would: a synthetic
            // click has no point on the map for the picker of overlapping nodes.
            onNodeClick(node);
        });
        list.append(row);
    }
}

document.getElementById('node-search')?.addEventListener('input', renderNodeExplorer);
document.getElementById('fit-network').addEventListener('click', () => {
    const points = Object.values(markerById).filter(marker => nodeLayer.hasLayer(marker)).map(marker => marker.getLatLng());
    if (points.length) map.fitBounds(L.latLngBounds(points), { padding: [35, 35], maxZoom: 13 });
});

// The packets of the latest day: counted on the index of their time, however
// big the database.
(async () => {
    if (!document.getElementById('metric-packets')) return;
    const status = document.getElementById('metric-status');
    try {
        const response = await fetch('/api/v1/packets/count');
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const counts = await response.json();
        document.getElementById('metric-packets').textContent = Number(counts.packets || 0).toLocaleString(MeshI18n.language);
        status.removeAttribute('aria-busy');
        status.textContent = MeshI18n.t("Heard in the last 24 hours");
    } catch (error) {
        status.removeAttribute('aria-busy');
        status.textContent = MeshI18n.t("Packet totals unavailable");
        console.error('Dashboard totals:', error);
    }
})();
