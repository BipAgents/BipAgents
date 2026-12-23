// Runs in the guard's isolated world. Never include field values in a snapshot.
(({capture, selectors = [], indexed, point, active, element, submitter, frameParent = false, fieldCache}) => {
  const visible = e => e.getClientRects().length && e.checkVisibility({opacityProperty:true, visibilityProperty:true});
  const clean = s => (s || '').normalize('NFD').replace(/[\u0300-\u036f]/g,'').replace(/\s+/g,' ').trim().toLowerCase();
  const control = 'button,[role=button],a[href],input,select,textarea,[role=option],[role=checkbox],[role=radio],[role=combobox],[role=spinbutton],label';
  const all = capture || indexed ? document.querySelectorAll(control) : [];
  const headingNodes = [...document.querySelectorAll('h1,h2,h3,legend,[role=heading],[aria-current=step]')].filter(visible);
  const headings = headingNodes.map(e => clean(e.innerText));
  const primary = 'h1,[role=heading][aria-level="1"]';
  const title = headings.filter((_, i) => headingNodes[i].matches(primary + ',[aria-current=step]'))
    .map(h => h.slice(0,120)).join('|');
  const hasLabels = !!document.querySelector('label');
  const contactFields = [...document.querySelectorAll('input,textarea')];
  const isContact = e =>
    /\b(?:given-name|family-name|first.?name|last.?name|prenom|nom|surname|e-?mail|tel|phone|telephone|address|adresse|postal-code)\b/.test(
      clean([e.autocomplete,e.name,e.type,e.placeholder,e.getAttribute('aria-label'),hasLabels && e.labels?.[0]?.innerText].join(' '))) && visible(e);
  const contact = contactFields.some(isContact);
  const details = /(?:coordonnees|vos informations|contact details|your details|guest details|passenger details|kontaktdaten|datos de contacto|dati personali|contactgegevens)/;
  const body = document.body?.innerText || '';
  const text = contact || frameParent ? clean(body) : '';
  const total = /\b(?:total|gesamt|totaal|totale)\b.{0,45}(?:[€$£]|\b(?:eur|usd|gbp|chf)\b)/.test(text);
  // Check visibility only for plausible matches. Include disabled actions
  // without cloning them (a detached clone loses CSS and labelled-by sources).
  const scan = {};
  const payment = [...document.querySelectorAll(paymentSelector)]
    .some(e => finalPayment(e, false, '', scan) && visible(e));
  const contactStep = contact && headings.some(h => details.test(h));
  // A total and contact details lock order edits, but do not imply that
  // submitting the address form confirms payment.
  const isPaymentField = e => {
    if (!fieldCache || e.matches('iframe,frame')) return paymentField(e);
    if (!fieldCache.has(e)) fieldCache.set(e, paymentField(e));
    return fieldCache.get(e);
  };
  // Methods named beside what a checkout asks: who pays (more than a newsletter's e-mail field), or what is due. A cart's
  // « Moyens de paiement » are its shop's; one method to give and a price are a step whatever the price's words.
  const said = paymentSaid(body);
  const inCart = headings.some(h => /^(?:(?:mon|votre|your|my|shopping) )?(?:panier|cart|basket)\b/.test(h)) ||
    /\b(?:panier|cart|basket|bag|sac|warenkorb|carrito|cesta)\b/.test(title);
  // A page that still offers to put its article in the cart is the shop, whatever it says of its payment methods.
  const inShop = () => [...document.querySelectorAll(paymentSelector)].some(e => visible(e) &&
    /^(?:ajouter (?:au|a mon) panier|add to (?:cart|bag|basket)|in den warenkorb|anadir (?:al carrito|a la cesta))\b/i.test(paymentText(e.innerText || e.value || '')));
  const paymentStep = payment || said === 'card' ||
    (said && (contactStep || contactFields.filter(isContact).length > 1)) ||
    (said === 'one' && (methodTitle(body) || (methodLabel(body) && priced(body) && !inShop()))) ||
    (said === 'many' && !inCart && amountDue(body) && !inShop()) ||
    [...document.querySelectorAll('input,select,textarea,iframe,frame')].some(e => isPaymentField(e) && visible(e)) ||
    [...document.querySelectorAll('[role=radio],input[type=radio],select')].some(e => {
      const label = e.localName !== 'select' && (e.labels?.[0] || e).innerText || '';
      const named = clean([e.name, e.getAttribute('aria-label')].join(' '));
      return (/payment[-_ ]?method|\b(?:mode|moyen)s? de paiement/.test(named) || (paymentChoice.test(named + ' ' + clean(label)) &&
        !/\b(?:sans|rembours\w*|refund|without)\b/.test(clean(label)) && priced(body))) && (visible(e) || [...e.labels || []].some(visible));
    });
  const checkout = paymentStep ||
    (contact && (total || headings.some(h => /checkout|recapitulatif de la commande|order summary|votre panier|your cart/.test(h))) &&
      (headings.some(h => details.test(h)) || !!document.querySelector('[aria-current=step]') ||
       /\b(?:continuer vers le paiement|continue to payment|mode de paiement|payment method)\b/.test(text)));
  // A cart can precede checkout. Only use these earlier signals to guard
  // edits in embedded documents, never to classify payment buttons.
  const cartHeading = /^(?:(?:mon|votre|your|my|shopping) )?(?:panier|cart|basket|caisse|checkout|recapitulatif de la commande|order summary)\b/;
  const mainHeading = frameParent && headingNodes.findLast(e => e.matches(primary));
  const cartStep = (h, i) => {
    const node = headingNodes[i];
    // A site-wide cart heading can precede the actual product heading.
    if (node !== mainHeading && node.matches(primary) && !node.matches('[aria-current=step]')) return false;
    return cartHeading.test(h) || details.test(h) ||
      (node.matches('[aria-current=step]') && /\b(?:payment|paiement|livraison|shipping|delivery|billing)\b/.test(h));
  };
  // A single newsletter email field is common on product pages.
  const cart = frameParent && (checkout || contactStep || total || headings.some(cartStep) ||
    (contact && contactFields.filter(isContact).length > 1));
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
  // Who travels and where they live, by the control's own name: what surrounds it (« Passager 1 · Adulte ») makes it
  // no change of the order. Not when its choices name a fare or a price.
  const personal = /^(?:(?:civilite|salutation|anrede|tratamiento|aanhef|gender|genre|sexe|geslacht|geschlecht|title|titre|pays|country|nationality|nationalite|nacionalidad|nationalitat|nationaliteit|pais|land)(?: (?:de |du |de la |of |of the )?(?:passager|passagere|voyageur|passenger|traveller|traveler|residence|naissance|birth))?(?: \d+)?|(?:pays|country) ?\/ ?region|mr|mme|mrs|ms|miss|mlle|mx|monsieur|madame|herr|frau|sra?|senora?|dhr|mevr)\.?$/;
  const isPersonal = e => {
    const label = e.labels?.[0] || e.closest('label');
    const name = clean(e.getAttribute('aria-label') || (label === e ? e.innerText : label?.textContent.replace(e.textContent,'')))
      .replace(/ ?(?:[*:]|\((?:obligatoire|required)\))$/,'');
    // « M » alone is also a size.
    return (personal.test(name) || (/^m\.?$/.test(name) && /civil|title|salut|gender|sexe|honorific/i.test(e.name))) &&
      !/[€$£]|\b(?:eur|usd|gbp|chf|adulte?s?|enfants?|child(?:ren)?|seniors?|tarifs?|fares?|bag(?:age)?s?|sieges?|seats?)\b/.test(clean(e.textContent));
  };
  const changesOrder = e => {
    if (isPersonal(e)) return false;
    const words = clean([e.id,e.name,e.getAttribute('aria-label'),e.title,e.placeholder,e.innerText?.slice(0,160),
      e.labels?.[0]?.innerText,e.closest('label')?.innerText,e.getAttribute('data-testid')].join(' ')).replace(/[_-]/g,' ');
    if (/\bcookies?\b|carte bancaire|pay by card|payment method|mode de paiement/.test(words)) return false;
    const row = e.closest('article,li,tr,[role=listitem],[role=row],fieldset');
    const context = words + ' ' + clean(row?.innerText?.slice(0,220));
    const extra = /\b(?:add|remove|upgrade|ajouter|retirer|supprimer|bagages?|bag(?:s|gage)?|luggage|gepack|equipaje|bagagli|assurance|insurance|versicherung|seguro|assicurazione|supplements?|extras?|add ons?|options?|quantity|quantite|qty|count|anzahl|cantidad|aantal|seats?|sieges?|adults?|adultes?|rooms?|chambres?|tarif|fare|offre|offer|increase|decrease|augmenter|diminuer)\b/;
    return extra.test(words) || /^[+\-−]$/.test(e.innerText?.trim()) ||
      (extra.test(context) && e.matches('button,select,[role=button],input[type=checkbox],input[type=radio],[role=checkbox],[role=radio]')) ||
      e.matches('[role=spinbutton],input[type=number][step="1"]') ||
      (/[€$£]\s*\d|\d\s*[€$£]/.test(context) && e.matches('[role=checkbox],input[type=checkbox],select,[role=option]'));
  };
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
  // The bridge reads the parent separately, including across origins.
  const embedded = window !== top;
  const edit = (embedded || checkout) && [...targets].some(changesOrder);
  return {screen:[performance.timeOrigin,location.href,title],controls,checkout,contactStep,paymentStep,cart,
    orderChange:checkout && edit, frameEdit:embedded && edit};
})
