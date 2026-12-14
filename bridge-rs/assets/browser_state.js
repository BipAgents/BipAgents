// Short action result. Never read field values, hidden markup or arbitrary attributes.
(() => {
  const clean = s => (s || '').replace(/\s+/g,' ').trim();
  const shown = e => !e.closest('[inert],[aria-hidden=true]') && e.getClientRects().length &&
    e.checkVisibility({opacityProperty:true,visibilityProperty:true});
  const modal = [...document.querySelectorAll('dialog:modal,[aria-modal=true]')].find(shown);
  const scope = modal || document.body;
  if (!scope) return '';
  const money = /(?:\d[.,]\d\d\s*(?:[€$£]|EUR|USD|GBP)|[€$£]\s*\d)/i;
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
      (field ? e.placeholder || e.name || e.type : e.innerText || e.title)).slice(0,70);
    if (!name) continue;
    let context = '';
    if (!field && !option) {
      for (let n=e.parentElement, i=0; n && n !== scope && i<6; n=n.parentElement,i++) {
        const words = clean(n.innerText);
        if (words.length > 600) break;
        if (money.test(words)) { context=words.slice(0,170); break; }
      }
    }
    labels.set(name,1+(labels.get(name)||0));
    rows.push({e,name,field,context,score:option ? 0 : field ? 1 : context ? 2 : e.tagName==='A' ? 4 : 3});
    if (rows.length >= 350) break;
  }
  const lines = [];
  if (modal) lines.push('Modal: '+clean(modal.innerText).slice(0,380));
  for (const error of scope.querySelectorAll('[role=alert],[aria-live=assertive]')) {
    if (shown(error) && clean(error.innerText)) lines.push('Alert: '+clean(error.innerText).slice(0,180));
    if (lines.length > 4) break;
  }
  for (const {e,name,field,context} of rows.sort((a,b) => a.score-b.score)) {
    const ref = field || labels.get(name)>1 || context ? selector(e) : '';
    const status = e.disabled || e.getAttribute('aria-disabled')==='true' ? ' disabled' :
      e.checked || e.getAttribute('aria-selected')==='true' ? ' selected' : '';
    lines.push((ref ? ref+' ' : '') + name + status + (context ? ' — '+context : ''));
    if (lines.length >= 32 || lines.join('\n').length >= 2750) break;
  }
  const content = modal || scope.querySelector('main,[role=main]') || scope;
  const prices = (content.innerText || '').split('\n').filter(t => money.test(t)).slice(0,16).map(clean);
  if (prices.length) lines.unshift('Prices: '+prices.join(' | ').slice(0,300));
  return lines.join('\n').slice(0,3100);
})()
