// Short action result. Never read field values, hidden markup or arbitrary attributes.
((includeControls, framesIn) => {
  const clean = s => (s || '').replace(/\s+/g,' ').trim();
  const shown = e => !e.closest('[inert],[aria-hidden=true]') && e.getClientRects().length &&
    e.checkVisibility({opacityProperty:true,visibilityProperty:true});
  const modal = [...document.querySelectorAll('dialog:modal,[aria-modal=true]')].find(shown);
  const scope = modal || document.body;
  if (!scope) return {login:false, text:''};
  // A sign-in link in the header is optional. Only report an actual, visible
  // credential step with its own heading and no way to continue as a guest.
  const main = modal || scope.querySelector('main,[role=main]') || scope;
  const identity = [...main.querySelectorAll('input')].find(e => {
    if (!shown(e)) return false;
    if (e.matches('[type=email],[type=password],[autocomplete~=username],[autocomplete~=current-password]')) return true;
    if (!['text','tel'].includes(e.type)) return false;
    const hint = [e.labels?.[0]?.innerText,e.placeholder,e.getAttribute('aria-label'),e.inputMode].join(' ');
    return /\b(?:e-?mail|identifiant|adresse électronique|téléphone|phone|mobile|username)\b/i.test(hint);
  });
  const title = clean([...main.querySelectorAll('h1,[role=heading],h2')].find(shown)?.innerText);
  const login = /^(?:connexion|connectez-vous|se connecter|identifiez-vous|sign in|log in|anmelden)(?: ou (?:creez|créez) un compte| pour continuer| to continue| or create (?:an )?account)?[.!]?$/i.test(title) &&
    !!identity &&
    !/sans compte|sans (?:me |se |vous )?connecter|invit[ée]|as (?:a )?guest|without (?:an account|signing in)|als gast/i.test(scope.innerText);
  if (!includeControls) return {login, text:''};
  const money = /(?:\d[.,]\d\d\s*(?:[€$£]|EUR|USD|GBP)|[€$£]\s*\d)/i;
  // Deep result lists often have no stable IDs. Count all elements of this
  // tag (including hidden ones), exactly as the click guard's XPath does.
  const positions = new Map();
  const indexed = e => {
    const tag=e.localName;
    if (!/^[a-z][a-z0-9-]*$/.test(tag) || e.namespaceURI!=='http://www.w3.org/1999/xhtml') return '';
    if (!positions.has(tag)) positions.set(tag,new Map([...document.getElementsByTagName(tag)].map((el,i)=>[el,i+1])));
    const index=positions.get(tag).get(e);
    return index ? '(//'+tag+')['+index+']' : '';
  };
  const selector = e => {
    const path = [];
    for (let node=e; node && node !== document.body; node=node.parentElement) {
      if (node.id && node.id.length < 60 && document.querySelectorAll('#'+CSS.escape(node.id)).length === 1) {
        path.unshift('#'+CSS.escape(node.id));
        break;
      }
      const tag = node.tagName.toLowerCase();
      const siblings = [...node.parentElement.children].filter(x => x.tagName === node.tagName);
      path.unshift(siblings.length > 1 ? tag+':nth-of-type('+(siblings.indexOf(node)+1)+')' : tag);
      if (path.length > 8) return '';
    }
    return path.join('>');
  };
  const labels = new Map(), rows = [];
  const controls = 'button,[role=button],[role=option],[role=radio],[role=combobox],input:not([type=hidden]),select,textarea,[role=gridcell],a[href]';
  for (const e of scope.querySelectorAll(controls)) {
    if (!shown(e)) continue;
    const field = e.matches('input,textarea,select,[role=combobox]');
    const option = e.matches('[role=option],[role=gridcell]');
    const name = clean(e.getAttribute('aria-label') || e.labels?.[0]?.innerText ||
      (e.matches('input[type=submit],input[type=button]') ? e.value : '') ||
      (field ? e.placeholder || e.name || e.type : e.innerText || e.title)).slice(0,70);
    if (!name) continue;
    let context = '';
    if (!field && !option) {
      for (let n=e.parentElement, i=0; n && n !== scope && n !== main && i<10; n=n.parentElement,i++) {
        if (n.querySelector('input:not([type=hidden]),textarea,select,[role=combobox]')) break;
        const words = clean(n.innerText);
        if (words.length > 900) break;
        if (n.querySelectorAll('button,[role=button],a[href]').length > 8) break;
        if (money.test(words)) {
          const seen=new Set([name]);
          const parts=(n.innerText || '').split('\n').map(clean).filter(Boolean);
          // Keep the offer's times, stops and price together without repeated screen-reader labels.
          const uniq=parts.filter((word,idx) => {
            if (seen.has(word) || parts[idx+1] && word.endsWith(': '+parts[idx+1])) return false;
            seen.add(word);
            return true;
          });
          context=uniq.join(' ').slice(0,150);
          if (!money.test(context)) {
            const p = uniq.find(w => money.test(w));
            if (p) context = (context.slice(0,120) + ' ' + p).trim();
          }
          break;
        }
      }
    }
    labels.set(name,1+(labels.get(name)||0));
    const secondary = !!e.closest('header,footer,nav,[role=navigation]');
    const cta = /^(?:continuer|continue|choisir|choose|s[eé]lectionner|select|r[eé]server|book|ajouter(?:\s+au\s+panier)?|add\s+to\s+(?:cart|bag|basket)|acheter|buy|voir(?:\s+l['’]offre)?|suivant|next|valider|confirm|weiter|ausw[aä]hlen|buchen|elegir|seleccionar|reservar|kiezen|doorgaan)$/i;
    const score = option ? (e.disabled ? 5 : 0) :
      field ? 1 :
      secondary ? 5 :
      context && cta.test(name) ? 1.2 :
      context && money.test(name) ? 1.5 :
      context ? 2.5 :
      e.tagName==='A' ? 4 : 3;
    rows.push({e,name,field,option,context,secondary,score});
    if (rows.length >= 350) break;
  }

  // Track changes against the previous view of this tab in the guard's isolated world.
  const prev = globalThis.__bipPrevState;
  const curUrl = location.href;
  const sameUrl = !!prev && prev.url === curUrl;
  const curKeys = new Set();
  const rendered = [];
  for (const r of rows) {
    const {e,name,field,context,secondary} = r;
    let ref = field || labels.get(name)>1 || context || (e.id && e.tagName!=='A') ? selector(e) : '';
    if (!field && (context || labels.get(name)>1) && (!ref || ref.length>55)) ref=indexed(e) || ref;
    const status = e.disabled || e.getAttribute('aria-disabled')==='true' ? ' disabled' :
      e.readOnly ? ' read-only: click to choose' :
      e.checked || e.getAttribute('aria-selected')==='true' ? ' selected' :
      field && !e.matches('[type=checkbox],[type=radio],[type=password]') && !!e.value ? ' filled' :
      !field && !secondary && e.getAttribute('aria-expanded')==='false' ? ' folded: click for its details' : '';
    const key = (ref || name) + '|' + name + '|' + status + '|' + context.slice(0,40);
    curKeys.add(key);
    const isNew = sameUrl && !prev.keys.has(key);
    const line = (isNew ? '* ' : '') + (ref ? ref+' ' : '') + name + status + (context ? ' — '+context : '');
    // Slightly prioritize newly appeared non-secondary controls so opened dialogs/lists/CTAs surface immediately.
    const sortScore = isNew && !secondary && r.score > 0 ? Math.max(0.5, r.score - 0.8) : r.score;
    rendered.push({line, isNew, secondary, sortScore});
  }

  const alerts = [];
  if (modal) alerts.push('Modal: '+clean(modal.innerText).slice(0,380));
  for (const error of scope.querySelectorAll('[role=alert],[aria-live=assertive]')) {
    if (shown(error) && clean(error.innerText)) alerts.push('Alert: '+clean(error.innerText).slice(0,180));
    if (alerts.length > 4) break;
  }
  const alertKey = alerts.join('|');
  const bodyLen = (document.body?.innerText || '').length;

  let added = 0, removed = 0;
  if (sameUrl) {
    for (const k of curKeys) if (!prev.keys.has(k)) added++;
    for (const k of prev.keys) if (!curKeys.has(k)) removed++;
  }
  globalThis.__bipPrevState = {url: curUrl, keys: curKeys, modal: !!modal, alertKey, bodyLen};

  const head = [];
  if (!sameUrl) {
    const t = clean(document.title).slice(0,80);
    head.push('Page: ' + (t ? t + ' | ' : '') + curUrl.slice(0,160));
  } else if (modal && !prev.modal) {
    head.push('Changed: dialog opened (+' + added + ' new (*))');
  } else if (added > 0 || removed > 0) {
    head.push('Changed: +' + added + ' new (*), -' + removed + ' gone');
  } else if (alertKey !== prev.alertKey) {
    head.push('Changed: alert updated');
  } else if (Math.abs(bodyLen - prev.bodyLen) > 20) {
    head.push('Changed: page text updated');
  } else {
    head.push('Changed: no visible control change');
  }
  const prices = [...new Set((main.innerText || '').split('\n').filter(t => money.test(t)).map(clean))].slice(0,18);
  if (prices.length) head.push('Prices: '+prices.join(' | ').slice(0,340));
  head.push(...alerts, ...framesIn(scope));

  rendered.sort((a,b) => a.sortScore - b.sortScore);
  const maxLines = 44, maxChars = 3400;
  const allLines = rendered.map(r => r.line);
  const body = [];
  const headChars = head.join('\n').length + 1;
  const availChars = Math.max(800, maxChars - headChars);
  if (allLines.length <= maxLines && allLines.join('\n').length <= availChars) {
    body.push(...allLines);
  } else {
    // Keep 80% head + 20% tail (preferring primary/bottom non-secondary controls so submit/continue buttons stay visible).
    const headBudget = Math.floor(availChars * 0.78);
    const tailBudget = Math.floor(availChars * 0.20);
    const headLines = [];
    let used = 0;
    for (const l of allLines) {
      if (headLines.length >= 34 || used + l.length + 1 > headBudget) break;
      headLines.push(l);
      used += l.length + 1;
    }
    const rest = rendered.slice(headLines.length);
    const tailPool = rest.filter(r => !r.secondary).length ? rest.filter(r => !r.secondary) : rest;
    const tailLines = [];
    let tUsed = 0;
    for (let i = tailPool.length - 1; i >= 0; i--) {
      const l = tailPool[i].line;
      if (tailLines.length >= 8 || tUsed + l.length + 1 > tailBudget) break;
      tailLines.unshift(l);
      tUsed += l.length + 1;
    }
    const omitted = Math.max(0, allLines.length - headLines.length - tailLines.length);
    body.push(...headLines);
    if (omitted > 0) body.push('... (' + omitted + ' controls omitted) ...');
    body.push(...tailLines);
  }
  return {login, text: [...head, ...body].join('\n').slice(0,3800)};
})
