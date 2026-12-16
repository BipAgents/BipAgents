// Runs in the guard's isolated world. Never include field values in a snapshot.
(indexed => {
  const visible = e => e.getClientRects().length && e.checkVisibility({opacityProperty:true, visibilityProperty:true});
  const clean = s => (s || '').normalize('NFD').replace(/[\u0300-\u036f]/g,'').replace(/\s+/g,' ').trim().toLowerCase();
  const buttons = [...document.querySelectorAll('button,[role=button],input[type=submit],input[type=button],input[type=image],a[href]')];
  const fields = [...document.querySelectorAll('input:not([type=hidden]),select,textarea')].filter(visible);
  const title = [...document.querySelectorAll('h1,[role=heading][aria-level="1"],[aria-current=step]')].filter(visible)
    .map(e => clean(e.innerText).slice(0,120)).join('|');
  const contact = fields.filter(e => /\b(?:given-name|family-name|first.?name|last.?name|prenom|nom|surname|e-?mail|tel|phone|telephone|address|adresse|postal-code)\b/.test(
    clean([e.autocomplete,e.name,e.type,e.placeholder,e.getAttribute('aria-label'),e.labels?.[0]?.innerText].join(' '))));
  const headings = [...document.querySelectorAll('h1,h2,h3,legend,[role=heading]')].filter(visible).map(e => clean(e.innerText));
  const details = /(?:coordonnees|vos informations personnelles|contact details|your details|guest details|passenger details|kontaktdaten|datos de contacto|dati personali|contactgegevens)/;
  const money = /(?:[€$£]|\b(?:EUR|USD|GBP|CHF)\b)/.test(document.body?.innerText || '');
  const checkout = buttons.some(e => {
    if (!visible(e)) return false;
    if (finalPayment(e)) return true;
    if (!e.disabled && e.getAttribute('aria-disabled') !== 'true') return false;
    const enabled = e.cloneNode(true);
    enabled.removeAttribute('disabled');
    enabled.removeAttribute('aria-disabled');
    return finalPayment(enabled);
  }) || (money && fields.some(e => e.matches('[autocomplete~=cc-number],[autocomplete~=cc-csc]'))) ||
    (contact.length && (headings.some(h => details.test(h)) ||
      (contact.length >= 2 && money &&
       (contact.some(e => e.required || e.getAttribute('aria-required') === 'true') ||
        /(?:total|checkout|reservation|booking|commande|order)/i.test(document.body.innerText)))));
  // A transient re-render (e.g. hiding the pay button during recalculation)
  // cannot unlock this checkout. Only a new document starts a new view.
  if (checkout) globalThis.__bipCheckout = true;
  const screen = [performance.timeOrigin, location.href, title];
  if (indexed) {
    // Include hidden siblings in the order, as XPath does. A changed offer
    // around an identically labelled button must invalidate its position too.
    let hash = 2166136261;
    for (const e of [...buttons,...fields]) {
      const row = e.closest('article,li,tr,[role=listitem],[role=row]');
      const key = [e.localName,e.id,e.name,e.getAttribute('aria-label'),e.innerText?.slice(0,100),
        row?.innerText?.slice(0,180)].join('|');
      for (let i=0; i<key.length; i++) hash = Math.imul(hash ^ key.charCodeAt(i),16777619);
    }
    screen.push(hash);
  }
  return {screen, checkout:!!globalThis.__bipCheckout};
})
