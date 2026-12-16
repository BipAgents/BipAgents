// Fixed, read-only expression in the active tab's isolated world. An empty
// overlay anchor often covers a whole card. Its heading is the useful label.
(() => {
    const seen = new Set(), rows = [];
    // Drop credentials, including repeated or encoded query keys and fragment
    // parameters. Preserve unrelated parameters verbatim, including their order.
    function sensitive(key) {
        try { key = decodeURIComponent(key); } catch { return true; }
        key = key.replace(/([a-z])([A-Z])/g, '$1_$2').toLowerCase();
        return /(?:^|[^a-z0-9])(?:token|access_token|id_token|jwt|sig|signature|session(?:id)?|sid|auth(?:orization)?|credential|secret|password|passwd|api_?key|csrf|xsrf|nonce|bearer)(?:$|[^a-z0-9])/.test(key);
    }
    function safeURL(url) {
        const parts = url.split('#');
        return parts.map((part, i) => {
            const q = part.indexOf('?');
            if (q < 0 && (!i || !part.includes('='))) return part;
            const base = part.slice(0, q + 1);
            const params = part.slice(q + 1).split('&').filter(pair => !sensitive(pair.split('=', 1)[0]));
            return params.length ? base + params.join('&') : base.slice(0, -1);
        }).filter(Boolean).join('#');
    }
    const clean = s => (s || '').replace(/([^\s?&#=]+)=([^\s&#]*)/g,
        (pair, key) => sensitive(key) ? '' : pair).replace(/\s+/g, ' ').trim().slice(0, 100);
    // Compare like-for-like counts. Total guests can include children.
    const keys = {
        checkin:'arrival', arrival:'arrival', arrivaldate:'arrival', startdate:'arrival', fromdate:'arrival',
        checkout:'departure', departure:'departure', departuredate:'departure', enddate:'departure', todate:'departure',
        adults:'adults', adult:'adults', groupadults:'adults', numadults:'adults', numberofadults:'adults',
        guests:'guests', guestcount:'guests', travelers:'guests', travellers:'guests', passengers:'guests',
        children:'children', groupchildren:'children', rooms:'rooms', norooms:'rooms'
    };
    function filters(url) {
        const out = [];
        for (const [key, value] of url.searchParams) {
            const field = keys[key.toLowerCase().replace(/[-_]/g,'')];
            if (!field || !value) continue;
            const date = value.match(/^(\d{4})[-/]?(\d\d)[-/]?(\d\d)(?:T.*)?$/);
            if (date && ['arrival','departure'].includes(field)) out.push([field,date.slice(1).join('-')]);
            else if (/^\d{1,3}$/.test(value)) out.push([field,String(Number(value))]);
        }
        return out;
    }
    const search = new Map(filters(new URL(location.href)));
    const nearby = /(?:dates? (?:voisines?|proches?|flexibles?|similaires?|différentes?)|autres dates|nearby dates|other dates|similar dates|flexible dates|alternative dates|different dates|fechas cercanas|otras fechas|andere reisedaten|andere data|date vicine)/i;
    const sections = [...document.querySelectorAll('h1,h2,h3,[role=heading]')].filter(e =>
        e.getClientRects().length && !e.closest('article,li,[role=listitem]') && nearby.test(e.innerText));
    function warning(a, url) {
        const diff = filters(url).filter(([k,v]) => search.has(k) && search.get(k) !== v).map(([k]) => k);
        if (sections.some(h => {
            const scope = h.closest('section,[role=region]') || h.parentElement;
            if (!scope || scope.matches('body,main,[role=main]') || !scope.contains(a)) return false;
            if (!(h.compareDocumentPosition(a) & Node.DOCUMENT_POSITION_FOLLOWING)) return false;
            return ![...scope.querySelectorAll('h1,h2,h3,[role=heading]')].some(next =>
                next !== h && !next.closest('article,li,[role=listitem]') &&
                (h.compareDocumentPosition(next) & Node.DOCUMENT_POSITION_FOLLOWING) &&
                (next.compareDocumentPosition(a) & Node.DOCUMENT_POSITION_FOLLOWING));
        })) diff.push('nearby dates');
        return diff.length ? '[Different search: '+[...new Set(diff)].join(', ')+'. Exclude] ' : '';
    }
    let remaining = 12000;
    for (const root of [document.querySelector('main, [role=main]'), document.body]) {
        if (!root) continue;
        for (const a of root.querySelectorAll('a[href]')) {
            if (rows.length >= 40 || remaining < 20) break;
            const href = a.getAttribute('href').trim();
            if (!href || href.startsWith('#') || !a.getClientRects().length ||
                getComputedStyle(a).visibility !== 'visible') continue;
            let u;
            try { u = new URL(href, document.baseURI); } catch { continue; }
            if (!['http:', 'https:'].includes(u.protocol) || u.username || u.password ||
                u.href.length > 2048) continue;
            const address = safeURL(u.href);
            if (seen.has(address)) continue;
            const card = a.closest('article, li, [role=listitem]') ||
                (a.parentElement?.querySelectorAll('a[href]').length === 1 ? a.parentElement : a);
            const heading = card?.querySelector('h2,h3,h4,[role=heading]');
            const label = clean(a.getAttribute('aria-label') || a.innerText || a.title ||
                a.querySelector('img[alt]')?.alt);
            const title = clean(heading?.innerText);
            const name = title && title !== label ? clean(title + ' ' + label) : label;
            const row = warning(a, u) + (name || 'Link') + ' -> ' + address;
            if (row.length > remaining) continue; // never return a partial address
            seen.add(address);
            remaining -= row.length + 1;
            rows.push(row);
        }
    }
    return rows.join('\n') || 'No visible HTTP links found.';
})()
