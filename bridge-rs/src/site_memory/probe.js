// Runs inside the existing, isolated page check. Only the separate local cache may receive public city pairs.
(() => {
  try {
    if (location.protocol !== 'https:' || location.port || location.hash ||
        location.username || location.password || document.readyState === 'loading') return null;
    const nav = performance.getEntriesByType('navigation')[0];
    const status = nav && nav.responseStatus;
    const body = document.body.innerText;
    const privatePage = document.querySelector('input[type=password],input[autocomplete^="cc-"],input[autocomplete="one-time-code"],[href*="logout" i],[href*="signout" i],[data-authenticated=true]') ||
      /sign out|log out|logout|déconnexion|déconnecter|abmelden|cerrar sesión|my orders|mes commandes|payment method|moyen de paiement/i.test(body);
    // Existing hints are safe on a signed-in home page. Never learn from that page.
    const restricted = privatePage || /sign in to (continue|view|see)|log in to (continue|view|see)|please (sign|log) in|connectez-vous pour|connexion (requise|obligatoire)|veuillez vous connecter|anmeldung erforderlich|inicia sesión para/i.test(body);
    const home = location.pathname === '/' && !location.search;
    const guest = !restricted && [...document.querySelectorAll('a,button,[role=button]')].some(e =>
      e.getClientRects().length && /^(log in|login|sign in|se connecter|connexion|anmelden|iniciar sesión)$/i.test(e.innerText.trim()));
    if (home) {
      const page = {guest, host:location.hostname, path:'/', keys:[], status};
      if (!guest || status !== 200) return page;
      // Only a single search field, no fixed parameters, no remote descriptor.
      function route(address, name) {
        const u = new URL(address, document.baseURI);
        if (u.origin !== location.origin || u.username || u.password || u.hash || u.search ||
            !/^\/[A-Za-z0-9./_-]{0,64}$/.test(u.pathname) || !/^[a-zA-Z_]{1,32}$/.test(name)) return;
        return [u.pathname, name];
      }
      for (const script of [...document.querySelectorAll('script[type="application/ld+json"]')].slice(0,8)) {
        if (script.textContent.length > 32768) continue;
        let data;
        try { data = JSON.parse(script.textContent); } catch { continue; }
        for (const site of [data?.['@graph'] || data].flat().slice(0,16)) {
          if (site?.['@type'] !== 'WebSite') continue;
          for (const action of [site.potentialAction].flat().slice(0,8)) {
            if (action?.['@type'] !== 'SearchAction' || (action.target?.httpMethod || 'GET') !== 'GET') continue;
            const template = action.target?.urlTemplate || action.target;
            if (typeof template !== 'string') continue;
            const match = template.match(/^([^?#]+)\?([a-zA-Z_]+)=\{[a-zA-Z_]+\}$/);
            if (match && (page.declared = route(match[1],match[2]))) return page;
          }
        }
      }
      for (const form of [...document.forms].slice(0,24)) {
        if (form.method !== 'get' || form.elements.length > 12) continue;
        const inputs = [...form.elements];
        if (inputs.some(e => e.hasAttribute('formaction') || e.hasAttribute('formmethod'))) continue;
        const named = inputs.filter(e => e.name && !e.disabled);
        if (named.length !== 1 || named[0].tagName !== 'INPUT' || !named[0].getClientRects().length ||
            !(named[0].type === 'search' || (form.getAttribute('role') === 'search' && named[0].type === 'text'))) continue;
        if ((page.declared = route(form.action,named[0].name))) break;
      }
      return page;
    }
    if (!guest) return null;
    const keys = [...new URLSearchParams(location.search)].map(([key, value]) => {
      if (!/^(date|rideDate|departureDate|returnDate|checkin|checkout)$/.test(key)) return key;
      if (/^\d{4}-\d\d-\d\d$/.test(value)) return key + ':yyyy-mm-dd';
      if (Number(value.slice(0, 2)) > 12) {
        if (/^\d\d\.\d\d\.\d{4}$/.test(value)) return key + ':dd.mm.yyyy';
        if (/^\d\d\/\d\d\/\d{4}$/.test(value)) return key + ':dd/mm/yyyy';
      }
      return key;
    });
    if (keys.length > 64 || keys.some(k => /token|auth|session|password|payment|account|email|address/i.test(k))) return null;
    const page = {guest:true, host:location.hostname, path:location.pathname, keys, status};
    if (status !== 200) return page;
    const scope = document.querySelector('main,[role=main]') || document.body;
    const text = scope.innerText;
    const results = scope.querySelectorAll('[itemtype$="/Product"],[itemtype$="/Offer"],[data-testid*="result-item"],[class~="result"],[class~="search-result"],[role=listitem],article');
    const listed = Array.from(results).filter(el => el.getClientRects().length && el.querySelector('a[href],button')).length;
    page.empty = /\b(no results|aucun résultat|keine ergebnisse|sin resultados)\b/i.test(body);
    page.results = !page.empty && listed >= 2 &&
      /\b(results?|résultats?|ergebnisse|resultados)\b|[€£$]\s*\d|\d\s*[€£$]/i.test(text);
    if (page.results) {
      // Only explicit public city pairs. Keep these out of the note, the hint and the catalog.
      const params = new URLSearchParams(location.search);
      const cities = (params.get('route') || '').split('-');
      const ids = ['departureCity','arrivalCity'].map(k => params.get(k));
      if (cities.length === 2 && cities.every(s => /^[\p{L} ]{2,48}$/u.test(s) && text.includes(s)) &&
          ids.every(id => /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(id)) && ids[0] !== ids[1])
        page.cities = cities.map((city,i) => [city,ids[i]]);
    }
    return page;
  } catch (_) { return null; }
})()
