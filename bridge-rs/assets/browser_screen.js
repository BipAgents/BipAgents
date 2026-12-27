// Runs in the guard's isolated world. Never include field values in a snapshot.
(({capture, selectors = [], indexed, point, active, element, submitter, fieldCache}) => {
  const visible = e => e.getClientRects().length && e.checkVisibility({opacityProperty:true, visibilityProperty:true});
  const clean = s => (s || '').normalize('NFD').replace(/[\u0300-\u036f]/g,'').replace(/\s+/g,' ').trim().toLowerCase();
  const control = 'button,[role=button],a[href],input,select,textarea,[role=option],[role=checkbox],[role=radio],[role=combobox],[role=spinbutton],label';
  const all = capture || indexed ? document.querySelectorAll(control) : [];
  const headingNodes = [...document.querySelectorAll('h1,h2,h3,legend,[role=heading],[aria-current=step]')].filter(visible);
  const headings = headingNodes.map(e => clean(e.innerText));
  const primary = 'h1,[role=heading][aria-level="1"]';
  // The bar that follows the scroll repeats the page's heading (Booking, 25/12): counted once, a dialog's apart.
  const title = [...new Set(headingNodes.flatMap((e, i) => !e.matches(primary + ',[aria-current=step]') ? [] :
    (e.closest('dialog,[role=dialog],[aria-modal=true]') ? 'dialog ' : '') + headings[i].slice(0,120)))].join('|');
  const contactFields = [...document.querySelectorAll('input,textarea')];
  const contact = contactFields.some(e => isContact(e));
  const details = /(?:coordonnees|vos informations|contact details|your details|guest details|passenger details|kontaktdaten|datos de contacto|dati personali|contactgegevens)/;
  const text = contact ? clean(document.body?.innerText) : '';
  const total = named(text, amounts(text), 'total|gesamt|totaal');
  const contactStep = contact && headings.some(h => details.test(h));
  const isPaymentField = e => {
    if (!fieldCache || e.matches('iframe,frame')) return paymentField(e);
    if (!fieldCache.has(e)) fieldCache.set(e, paymentField(e));
    return fieldCache.get(e);
  };
  const paymentStep = readPage(isPaymentField).step;
  const checkout = ['pay','open','button'].includes(paymentStep) ||
    (contact && total && (contactStep || !!document.querySelector('[aria-current=step]')));
  const targets = new Set();
  if (submitter) targets.add(submitter);
  if (element) targets.add(element.closest(control) || element);
  if (point) {
    let hit = document.elementFromPoint(...point);
    while (hit?.shadowRoot) {
      const inner = hit.shadowRoot.elementFromPoint(...point);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    if (hit) targets.add(hit.closest(control) || hit);
  }
  for (const selector of selectors) {
    try {
      const e = /^\(*\//.test(selector)
        ? document.evaluate(selector,document,null,XPathResult.FIRST_ORDERED_NODE_TYPE,null).singleNodeValue
        : document.querySelector(selector);
      if (e?.nodeType === 1) targets.add(e.closest(control) || e);
    } catch {}
  }
  if (active && !targets.size && document.activeElement) targets.add(document.activeElement);
  // The key is an ordinal within this tag, as in (//button)[n]. Compare only
  // requested controls with the last read, never the whole set of siblings.
  const controls = {}, counts = new Map();
  if (capture || indexed) for (const e of all) {
    const tag = e.localName, index = counts.get(tag) || 0;
    counts.set(tag,index+1);
    if (!capture && !targets.has(e)) continue;
    const row = e.closest('article,li,tr,[role=listitem],[role=row]');
    const key = [e.id,e.name,e.getAttribute('aria-label'),e.getAttribute('href'),e.innerText?.slice(0,100),
      row?.innerText?.slice(0,180)].join('|').replace(/\b\d{1,2}:\d{2}\s*(?:min|remaining|restant)/gi,'');
    let hash = 2166136261;
    for (let i=0; i<key.length; i++) hash = Math.imul(hash ^ key.charCodeAt(i),16777619);
    controls[tag+index] = hash;
  }
  return {screen:[performance.timeOrigin,location.href,title],controls,checkout,contactStep,paymentStep};
})
