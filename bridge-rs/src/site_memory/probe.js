// Runs inside the existing, isolated page check.
(() => {
  try {
    const ready = document.readyState;
    if (location.protocol !== 'https:' || location.port || location.hash ||
        location.username || location.password) return null;
    const nav = performance.getEntriesByType('navigation')[0];
    const status = nav && nav.responseStatus;
    const body = document.body?.innerText || '';
    if (/verify (?:that )?you are (?:a )?human|just a moment\W|checking your browser|captcha challenge|vérifiez que vous êtes humain/i.test(body)) return null;
    const privatePage = document.querySelector('input[type=password],input[autocomplete^="cc-"],input[autocomplete="one-time-code"],[href*="logout" i],[href*="signout" i],[data-authenticated=true]') ||
      /sign out|log out|logout|déconnexion|déconnecter|abmelden|cerrar sesión|my orders|mes commandes|payment method|moyen de paiement/i.test(body);
    // Existing hints are safe on a signed-in home page. Never learn from that page.
    const restricted = privatePage || /sign in to (continue|view|see)|log in to (continue|view|see)|please (sign|log) in|connectez-vous pour|connexion (requise|obligatoire)|veuillez vous connecter|anmeldung erforderlich|inicia sesión para/i.test(body);
    const home = location.pathname === '/' && !location.search;
    const guest = !restricted && [...document.querySelectorAll('a,button,[role=button]')].some(e =>
      e.getClientRects().length && /^(log in|login|sign in|se connecter|connexion|anmelden|iniciar sesión)$/i.test(e.innerText.trim()));
    if (home) {
      const page = {guest, host:location.hostname, path:'/', keys:[], status, redirected:following};
      if (following || !guest || status !== 200 || ready !== 'complete') return page;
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
    if (!guest && (restricted || !(expectedTrip || following)) && ![400,404,410,422].includes(status)) return null;
    const keys = [...new URLSearchParams(location.search)].map(([key, value]) => {
      if (!/^[a-zA-Z_]{1,32}$/.test(key)) return null;
      if (!signedDateFields.includes(key)) return key;
      if (/^\d{4}-\d\d-\d\d$/.test(value)) return key + ':yyyy-mm-dd';
      // An early day is ambiguous unless this exact path and field already
      // have a signed layout. Never infer a new layout from such a date.
      const known = signedPair && location.pathname === signedPair[0] ? signedPair[3] : null;
      const clear = Number(value.slice(0, 2)) > 12;
      if ((clear || known === key + ':dd.mm.yyyy') && /^\d\d\.\d\d\.\d{4}$/.test(value)) return key + ':dd.mm.yyyy';
      if ((clear || known === key + ':dd/mm/yyyy') && /^\d\d\/\d\d\/\d{4}$/.test(value)) return key + ':dd/mm/yyyy';
      return key;
    });
    if (keys.length > 64 || keys.some(k => !k || /token|auth|session|password|payment|account|email|address/i.test(k))) return null;
    const page = {guest, host:location.hostname, path:location.pathname, keys, status};
    if (status !== 200) return page;
    const scope = document.querySelector('main,[role=main]') || document.body;
    if (ready !== 'complete' || !scope || (scope !== document.body && !scope.getClientRects().length)) return {pending:true};
    const text = scope.innerText;
    if (scope.matches?.('[aria-busy=true]') || [...scope.querySelectorAll('[aria-busy=true],progress,[role=progressbar]')].some(e => e.getClientRects().length) ||
        /\b(loading|chargement|please wait|veuillez patienter)\b/i.test(text)) return {pending:true};
    const results = scope.querySelectorAll('[itemtype$="/Product"],[itemtype$="/Offer"],[data-testid*="result-item"],[class~="result"],[class~="search-result"],[role=listitem],article');
    const listed = Array.from(results).filter(el => el.getClientRects().length && el.querySelector('a[href],button')).length;
    const priced = /[€£$]\s*\d|\d\s*[€£$]/.test(text);
    const unavailable = !listed && !priced &&
      /\b(no results?|no availability|sold out|aucun(?:e)? (?:résultat|trajet|offre|disponibilité|place)s?|complets?|complètes?|keine ergebnisse|sin resultados)\b/i.test(text);
    if (expectedTrip && (listed || priced || unavailable)) page.meaning = meaning(expectedTrip);
    page.empty = unavailable && (!expectedTrip || page.meaning.state === 'ok');
    page.results = listed >= 2 && (priced || /\b(results?|résultats?|ergebnisse|resultados)\b/i.test(text));
    if (page.results && guest && signedPair && location.pathname === signedPair[0]) {
      const params = new URLSearchParams(location.search);
      const ids = signedPair.slice(1,3).map(key => params.getAll(key));
      if (ids.every(values => values.length === 1 && /^(?:[0-9]{1,12}|[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12})$/.test(values[0]))) {
        page.codes = ids.map(values => values[0]);
      }
    }
    return page;
  } catch (_) { return null; }
})()
