// Runs inside the existing, isolated page check. Never return text, field values, or a full URL.
(() => {
  try {
    if (location.protocol !== 'https:' || location.port || location.hash ||
        location.username || location.password || document.readyState === 'loading') return null;
    const nav = performance.getEntriesByType('navigation')[0];
    const status = nav && nav.responseStatus;
    const body = document.body.innerText;
    const privatePage = document.querySelector('input[type=password],input[autocomplete^="cc-"],input[autocomplete="one-time-code"],[href*="logout" i],[href*="signout" i],[data-authenticated=true]') ||
      /sign out|log out|logout|déconnexion|déconnecter|abmelden|cerrar sesión|my orders|mes commandes|payment method|moyen de paiement/i.test(body);
    if (privatePage || /sign in to (continue|view|see)|log in to (continue|view|see)|please (sign|log) in|connectez-vous pour|connexion (requise|obligatoire)|veuillez vous connecter|anmeldung erforderlich|inicia sesión para/i.test(body)) return null;
    // A public front page can show a reviewed hint. Learning needs positive guest evidence too.
    if (location.pathname === '/' && !location.search)
      return {guest:true, host:location.hostname, path:'/', keys:[], status};
    const login = document.querySelectorAll('a,button,[role=button]');
    if (![...login].some(e => e.getClientRects().length &&
        /^(log in|login|sign in|se connecter|connexion|anmelden|iniciar sesión)$/i.test(e.innerText.trim()))) return null;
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
    return page;
  } catch (_) { return null; }
})()
