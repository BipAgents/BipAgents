// Short action result. Never read field values, hidden markup or arbitrary attributes.
(includeControls => {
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
      for (let n=e.parentElement, i=0; n && n !== scope && i<6; n=n.parentElement,i++) {
        if (n.querySelector('input,textarea,select,[role=combobox]')) break;
        const words = clean(n.innerText);
        if (words.length > 600) break;
        if (money.test(words)) {
          const seen=new Set([name]);
          const parts=(n.innerText || '').split('\n').map(clean).filter(Boolean);
          // Keep the offer's times and stops together. Visually hidden labels
          // and visible values can repeat the same text on accessible pages.
          context=parts.filter((word,i) => {
            if (seen.has(word) || parts[i+1] && word.endsWith(': '+parts[i+1])) return false;
            seen.add(word);
            return true;
          }).join(' ').slice(0,130);
          break;
        }
      }
    }
    labels.set(name,1+(labels.get(name)||0));
    const secondary = !!e.closest('header,footer,nav,[role=navigation]');
    rows.push({e,name,field,context,score:option ? (e.disabled ? 5 : 0) : field ? 1 : secondary ? 5 : context && money.test(name) ? 1.5 : context ? 2 : e.tagName==='A' ? 4 : 3});
    if (rows.length >= 350) break;
  }
  const lines = [];
  if (modal) lines.push('Modal: '+clean(modal.innerText).slice(0,380));
  for (const error of scope.querySelectorAll('[role=alert],[aria-live=assertive]')) {
    if (shown(error) && clean(error.innerText)) lines.push('Alert: '+clean(error.innerText).slice(0,180));
    if (lines.length > 4) break;
  }
  for (const {e,name,field,context} of rows.sort((a,b) => a.score-b.score)) {
    let ref = field || labels.get(name)>1 || context || (e.id && e.tagName!=='A') ? selector(e) : '';
    if (!field && (context || labels.get(name)>1) && (!ref || ref.length>55)) ref=indexed(e) || ref;
    const status = e.disabled || e.getAttribute('aria-disabled')==='true' ? ' disabled' :
      e.readOnly ? ' read-only: click to choose' :
      e.checked || e.getAttribute('aria-selected')==='true' ? ' selected' :
      field && !e.matches('[type=checkbox],[type=radio],[type=password]') && !!e.value ? ' filled' : '';
    lines.push((ref ? ref+' ' : '') + name + status + (context ? ' — '+context : ''));
    if (lines.length >= 32 || lines.join('\n').length >= 2750) break;
  }
  const prices = [...new Set((main.innerText || '').split('\n').filter(t => money.test(t)).map(clean))].slice(0,16);
  if (prices.length) lines.unshift('Prices: '+prices.join(' | ').slice(0,300));
  return {login, text:lines.join('\n').slice(0,3100)};
})
