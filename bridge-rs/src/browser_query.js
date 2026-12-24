// query_elements as the real server answers it (dom_handler.py): same elements, order and fields, in one read.
// First line: the elements as JSON. Second, when not all of them are there: why.
(({selector, text_filter, visible_only, limit}) => {
    const end = performance.now() + 3000, rows = [];
    const query = String(selector || '').trim(), wanted = String(text_filter || '').toLowerCase();
    const most = parseInt(limit, 10) || Infinity;
    const filled = n => n.nodeType !== Node.TEXT_NODE || n.data.trim();
    function text(root, max) {
        let out = '';
        (function walk(node) {
            if (node.shadowRoot) walk(node.shadowRoot);
            for (let n = node.firstChild; n && out.length < max; n = n.nextSibling) {
                if (n.nodeType !== Node.TEXT_NODE) walk(n);
                else if (n.data.trim()) out += (out && ' ') + n.data;
            }
        })(root);
        return out;
    }
    let found = [], size = 0, seen = 0;
    try {
        if (query.startsWith('//')) {
            const all = document.evaluate(query, document, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
            for (let i = 0; i < all.snapshotLength; i++) {
                const n = all.snapshotItem(i);
                found.push(n.nodeType === Node.ELEMENT_NODE ? n : n.ownerElement || n.parentElement);
            }
        } else found = document.querySelectorAll(query);
    } catch (e) { return '[]\nNot a CSS selector or an XPath starting with //: ' + e.message; }
    for (const e of found) {
        if (rows.length >= most) break;
        if (performance.now() > end || size > 60000) {
            return JSON.stringify(rows) + `\nStopped after ${seen} of ${found.length} matches (too many to read at once). `
                + 'Use a narrower selector, or a small limit.';
        }
        seen++;
        if (!e) continue;
        const words = text(e, wanted ? Infinity : 500);
        if (!words.toLowerCase().includes(wanted)) continue;
        const style = getComputedStyle(e);
        const visible = style.display !== 'none' && style.visibility !== 'hidden' && style.opacity !== '0';
        if (String(visible_only) !== 'false' && !visible) continue;
        const box = e.getClientRects()[0];
        const row = {selector: query, tag_name: e.localName, text: words.slice(0, 500) || null,
            attributes: Object.fromEntries([...e.attributes].map(a => [a.name === 'class' ? 'class_' : a.name, a.value])),
            is_visible: visible, is_clickable: false,
            bounding_box: box ? {x: box.x, y: box.y, width: box.width, height: box.height} : null,
            children_count: [...e.childNodes].filter(filled).length};
        rows.push(row);
        size += JSON.stringify(row).length;
    }
    return JSON.stringify(rows);
})
