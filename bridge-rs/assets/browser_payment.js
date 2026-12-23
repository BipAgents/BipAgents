// Chrome's AX name is checked before dispatch. During trusted events we also
// need synchronous evidence, including labels overridden in the AX tree (e.g.
// a title on an arrow button). Never treat a text field's value as its name.
const paymentSelector = 'button,[role=button],input[type=submit],input[type=button],input[type=image],a[href]';
const paymentButton = e => e?.closest(paymentSelector);
const paymentLabels = (button, generated = true) => {
  const labels = [button.innerText, button.getAttribute('aria-label'), button.getAttribute('title'),
    button.getAttribute('alt')];
  if (button.matches('input[type=submit],input[type=button],input[type=image]')) labels.push(button.value);
  const ids = button.getAttribute('aria-labelledby');
  if (ids) {
    const root = button.getRootNode();
    const refs = ids.trim().split(/\s+/).map(id => root.getElementById(id)).filter(Boolean);
    labels.push(refs.map(e => e.getAttribute('aria-label') || e.getAttribute('alt') || e.innerText || e.textContent).join(' '));
  }
  if (button.childElementCount) {
    for (const e of button.querySelectorAll('img[alt],[aria-label],svg title'))
      labels.push(e.getAttribute('alt') || e.getAttribute('aria-label') || e.textContent);
  }
  if (generated) {
    if (button.labels?.length) labels.push([...button.labels].map(e => e.innerText || e.textContent).join(' '));
    const content = pseudo => {
      const css = button.ownerDocument.defaultView.getComputedStyle(button, pseudo).content;
      return [...css.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(m => m[1]).join(' ');
    };
    const before = content('::before'), after = content('::after');
    labels.push(before, after, [before, button.innerText, after].join(' '));
  }
  return labels.filter(Boolean);
};
// At a payment step, what a button starts with when it orders, pays, gives or subscribes (« Confirmer le paiement »,
// « Subscribe », « Commander · 23,40 € »): app-like shops draw it outside any form. Not an address, a review nor a past
// order; nor « Payer par carte », « Pay by card »: a method's tab (`finalPay` has « Payer 42 € »).
const stepAction = /^(?:(?:je )?(?:confirme|valide|finalise)[rz]?|je donne|commander|passer (?:la |ma )?commande|acheter|s['’]abonner|je m['’]abonne|souscrire|demarrer|recharger|reserver|confirm|buy|place|purchase|subscribe|donate|book|request to book|start (?:my |your )?(?:free )?(?:membership|subscription|trial)|confirmar|comprar|realizar|finalizar|suscribir\w*|donar|reservar|bestatigen|bestellen|bestellung (?:abschicken|aufgeben)|kaufen|jetzt|buchen|abonnieren|spenden)(?![\p{L}\p{N}])(?!.*\b(?:adress?e|address|direccion|livraison|delivery|creneau|reception|receipt|e-?mail|a nouveau|again|avis|discussion|chat)\b)/iu;
const paymentText = s => s.normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/\s+/g,' ').trim();
const labelPrice = String.raw`(?:\s*[:–-]?\s*[(]?(?:€|£|[$]|eur|usd|gbp)?\s*\d[\d .,]*\s*(?:€|£|[$]|eur|usd|gbp)?[)]?)?$`;
const finalPay = new RegExp(String.raw`^(?:(?:commander|confirmer|reserver|valider) et payer|payer(?: maintenant| ma commande)?|pay(?: now)?|(?:confirm|book) and pay|place (?:your )?order|order now|confirm purchase|complete (?:order|purchase)|confirmer (?:la commande|ma commande)|jetzt (?:bezahlen|zahlungspflichtig bestellen)|zahlungspflichtig bestellen|pagar(?: ahora)?|paga ora|nu betalen)` + labelPrice, 'i');
// Words that also end a booking with nothing to pay now (a table, a visit): `bookingCost` decides.
const finalBooking = new RegExp(String.raw`^(?:confirm (?:your )?(?:booking|reservation)|book now|complete booking|confirmer la reservation)` + labelPrice, 'i');
// Words about paying are on ordinary pages too: « Moyens de paiement » closes SNCF Connect, Zalando or Nike (23/12: its
// dates could not be confirmed there nor a train chosen). Only what the page's own part says counts, never its footer,
// its menus nor a link to another page: 'card' one kept there, 'one' a method to give, 'many' methods in general.
const cardOnFile = /\b(?:visa|mastercard|amex|card|carte)\s+(?:(?:ending in|se terminant par)\s+|[*•·x]{2,}\s*)\d{4}\b|\bpaypal\W{1,3}[^\s@()]+@[^\s@]+\.\w/i;
const savedCards = /\b(?:(?:saved|stored) cards?|cartes?\s+(?:bancaires?\s+)?enregistr[eé]es?)\b/gi;
const oneMethod = /\b(?:(?:mode|moyen)\s+de\s+paiement|payment\s+method)\b/gi;
const someMethods = /\b(?:modes|moyens)\s+de\s+paiement(?!\s+(?:accept|propos))|(?<!accepted\s+)\bpayment\s+methods\b(?!\s+(?:we\s+)?accept)/gi;
const paymentSaid = body => {
  if (cardOnFile.test(body)) return 'card';
  const said = (text, words) => (text.match(words) || []).length;
  const kinds = [['card', savedCards], ['one', oneMethod], ['many', someMethods]].filter(([, words]) => said(body, words));
  if (!kinds.length) return '';
  const outside = ':not(main *,section *,article *,form *)';
  const aside = `footer${outside},[role=contentinfo],nav,[role=navigation],a[href]`;
  // A link which opens nothing else, changes the method kept here or is one of the steps, is the step's own; so are a
  // bar with the price due and the list of the steps. Their words can touch in textContent (« AideMoyens de paiement »).
  const own = e => e.matches('a[href]') ? !!e.closest('ol') || !/^https?:$/.test(e.protocol) || e.href.split('#')[0] === document.URL.split('#')[0] ||
    /^(?:modifier|changer|change|edit)\b/i.test(e.innerText.trim()) : !!e.querySelector('ol,[aria-current=step]') || amountDue(e.innerText || '');
  const others = [...document.querySelectorAll(aside)].filter(e => /pa(?:ie|y)ment|cards?|cartes?/i.test(e.textContent) &&
    !e.parentElement?.closest(aside) && e.checkVisibility({visibilityProperty:true}) && !own(e)).map(e => e.innerText || '');
  return kinds.find(([, words]) => said(body, words) > others.reduce((n, text) => n + said(text, words), 0))?.[0] || '';
};
// 'one' as a title or a label (« Mode de paiement »), not in a sentence (« aucuns frais pour le mode de paiement. »).
const methodLabel = body => body.split('\n').some(line => line.trim().length <= 80 && line.search(oneMethod) >= 0 &&
  (!/[.?!…]\s*$/.test(line) || /^\W*(?:veuillez |merci de |please )?(?:choisi(?:r|ssez)|s[eé]lectionne[rz]|select|choose)\b(?!.*(?:suivante|next))/i.test(line)));
// The step's own title and a method named on an order, when its price is folded away.
const methodTitle = body => body.split('\n').some(line => /^\W*(?:\d\W+)?(?:(?:choisissez |s[eé]lectionnez )?(?:votre |un )?(?:mode|moyen) de paiement|(?:(?:choose|select) )?(?:your |a )?payment method)\W*$/i.test(line)) &&
  paymentChoice.test(paymentText(body.replace(oneMethod, ''))) && /\b(?:commande|order|checkout|abonnement|subscription)\b/i.test(body);
const paymentChoice = /payment[-_ ]?method|\b(?:(?:mode|moyen)s? de paiement|carte (?:bancaire|bleue|de credit)|(?:credit|debit) card|paypal|visa|mastercard|apple ?pay|google ?pay|klarna|bancontact|twint|virement|sepa)\b/i;
const moneySign = String.raw`(?:\p{Sc}|zł|\b(?:eur|euros?|usd|gbp|chf|cad|aud|nzd|sgd|hkd|sek|nok|dkk|isk|pln|czk|huf|ron|lei|bgn|rsd|jpy|yen|cny|rmb|krw|twd|thb|baht|vnd|idr|myr|php|inr|ils|aed|sar|qar|tl|mad|dhs?|dirhams?|tnd|dzd|egp|zar|xof|xaf|fcfa|brl|reais|mxn|ars|clp|pesos?|rub|uah|kr|dollars?|pounds?|francs?)\b)`;
const moneyNumber = String.raw`(?:\d{1,3}(?:[ .,'’]\d{3})+(?:[.,]\d{1,2})?|\d+(?:[.,]\d{1,2})?)(?!\d)`;
const moneyAmount = `(?:${moneySign} ?${moneyNumber}|${moneyNumber} ?${moneySign})`;
const dueWords = '(?:total|gesamt|totaal|totale|montant|amount|due|a payer|a regler|to pay|zu zahlen|te betalen|a pagar|importe)';
const dueBefore = new RegExp(String.raw`\b${dueWords}\b.{0,45}$`, 'i');
const dueAfter = new RegExp(String.raw`^.{0,20}\b${dueWords}\b`, 'i');
const amounts = text => [...text.matchAll(new RegExp(moneyAmount, 'giu'))].filter(m => /[1-9]/.test(m[0]));
const priced = text => amounts(paymentText(text)).length > 0;
const dueNear = new RegExp(String.raw`\b(?:${dueWords.slice(3,-1)}|a donner|charged|you pay|vous payez)\b.{0,90}$`, 'i');
const amountDue = text => { const t = paymentText(text); return amounts(t).some(m => dueNear.test(t.slice(Math.max(0, m.index - 110), m.index)) ||
  dueAfter.test(t.slice(m.index + m[0].length, m.index + m[0].length + 40))); };
// « Total : 120 » in a money not known here: said to the person.
const dueNumber = new RegExp(String.raw`\b${dueWords}\b\D{0,15}\d[\d .,]*`, 'gi');
const freeBooking = /(?<!\b(?:no|not|non|pas|keine?|sans) )\b(?:reservation(?: est| sera)?(?: (?:entierement|totalement|toujours|100 ?%))? gratuite|reserve[rz] gratuitement|(?:booking|reservation) is (?:completely |always )?free|free (?:booking|reservation)|(?:book|reserve) for free|kostenlose? (?:reservier|buch)\w*|reserva(?:cion)? gratuita|reservar gratis|gratis reserver\w*|prenotazione gratuita)\b(?! (?:cancel|change|annul|modif))/i;
// What confirming a booking may cost, from everything the person can read here: `pay` (a price to pay, a card, a
// payment step: a payment like any other), else `ask`: the person answers a card first (booking_ok.rs), for this page
// and these amounts (`bookingOk`, from the bridge). Never pressed on the page's own « free »: words can always cost
// something not read here (review of 22/12: 35 invented pages of 42).
const bookingCost = (button, names) => {
  const doc = button.ownerDocument, root = button.getRootNode();
  const amount = new RegExp(moneyAmount, 'giu');
  if (doc !== document || window !== top || root.mode === 'closed' || names.some(s => s.match(amount))) return {state:'pay'};
  const shown = e => e.getClientRects().length && e.checkVisibility({visibilityProperty:true});
  let text = document.body?.innerText || '';
  const fields = [];
  // Open components and this site's own frames are read too.
  const read = from => {
    for (const e of from.querySelectorAll('*')) {
      if (e.matches('input,select,textarea,iframe,frame')) fields.push(e);
      if (e.shadowRoot) {
        text += '\n' + [...e.shadowRoot.children].map(c => c.innerText || '').join('\n');
        read(e.shadowRoot);
      } else if (e.matches('iframe,frame') && shown(e)) {
        let inner = null;
        try { inner = e.contentDocument; } catch {}
        if (inner?.body) { text += '\n' + inner.body.innerText; read(inner); }
      }
    }
  };
  read(document);
  text = paymentText(text);
  // « 45 ,00 € » drawn in pieces is no zero.
  const costs = m => /[1-9]/.test(m[0]) || /[\d.,] ?$/.test(text.slice(Math.max(0, m.index - 2), m.index));
  const found = [...text.matchAll(amount)], due = found.filter(m => dueBefore.test(text.slice(Math.max(0, m.index - 60), m.index)) ||
    dueAfter.test(text.slice(m.index + m[0].length, m.index + m[0].length + 40)));
  const step = [...document.querySelectorAll('h1,h2,h3,legend,[role=heading],[aria-current=step]')]
    .some(h => /^(?:\W*\d+\W*)?(?:paiement|payment|zahlung|pago|betaling|pagamento)\b/i.test(paymentText(h.innerText || '')) && shown(h));
  const free = freeBooking.test(text);
  const prices = [...new Set(found.filter(costs).map(m => m[0]))];
  if (step || cardOnFile.test(text) || paymentSaid(document.body?.innerText || '') || due.some(costs) || (prices.length && !free) ||
      fields.some(e => paymentField(e) && shown(e)) ||
      fields.some(e => /payment[-_ ]?method/i.test(e.name || '') && shown(e)) ||
      [...document.querySelectorAll(paymentSelector)].some(b => finalPay.test(paymentText(b.innerText || b.value || '')) && shown(b))) {
    return {state:'pay'};
  }
  prices.push(...[...text.matchAll(dueNumber)].map(m => m[0].trim()).filter(s => /[1-9]/.test(s)));
  const u = location.href.split('#')[0];
  return {state:'ask', booking:{ok:!!bookingOk && bookingOk.u === u && JSON.stringify(bookingOk.p) === JSON.stringify(prices), u, p:prices}};
};
// The booking a click on `e` confirms when only the person can say whether it may go; null for anything else.
const bookingAsk = e => {
  const button = paymentButton(e);
  if (!button) return null;
  const names = paymentLabels(button).map(paymentText);
  if (!names.some(s => finalBooking.test(s)) || names.some(s => finalPay.test(s))) return null;
  return bookingCost(button, names).booking || null;
};
const finalPayment = (e, paymentStep = false, axName = '', scanning = false) => {
  const button = scanning ? e : paymentButton(e);
  if (!button) return false;
  // For a plain text-only candidate the page scan needs no attribute
  // arrays, style lookups or URL resolution. The actual hit always takes
  // the complete path, including AX and generated content.
  if (scanning && !button.childElementCount && button.tagName !== 'INPUT' &&
      !button.hasAttribute('aria-label') && !button.hasAttribute('aria-labelledby') &&
      !button.hasAttribute('title') && !button.hasAttribute('alt')) {
    const text = paymentText(button.innerText || '');
    if (text && !finalPay.test(text) && !finalBooking.test(text) && !/^(?:acheter maintenant|buy now)$/i.test(text)) return false;
  }
  // A hosted checkout often starts with a link labelled "Pay". Keep guarding
  // scripted buttons and placeholder links which do not open another page.
  const raw = (button.getAttribute('href') || '').trim();
  if (button.matches('a[href]') && raw && !raw.startsWith('#') && /^https?:$/.test(button.protocol) &&
      button.href.split('#')[0] !== button.ownerDocument.URL.split('#')[0] && !button.hasAttribute('onclick')) return false;
  if (!button.form && button.matches('[role=tab],[role=radio],[role=option]')) return false;
  const submit = button.form && (button.type === 'submit' || button.type === 'image');
  // On large pages avoid pseudo-style resolution for every named row button.
  // Always read it on the actual target, even when it has visible text.
  const names = paymentLabels(button, !scanning || !button.innerText).concat(axName).map(paymentText);
  if (names.some(s => finalPay.test(s) || (submit && /^(?:acheter maintenant|buy now)$/i.test(s)))) return true;
  if (names.some(s => finalBooking.test(s))) {
    // A page scan reads the page once, not once for each of its booking buttons.
    const priced = names.some(s => s.match(new RegExp(moneyAmount, 'iu')));
    const {state, booking} = scanning && !priced ? (scanning.cost ??= bookingCost(button, names)) : bookingCost(button, names);
    // A doubt is asked where the button is pressed. It doesn't make the whole page a payment step.
    if (state === 'pay' || (state === 'ask' && !scanning && !booking.ok)) return true;
  }
  if (!paymentStep) return false;
  // Ambiguous submitters and icon-only actions at the payment step need confirmation.
  // Keep explicit navigation to the next step and order edits under their own guards.
  if (names.some(s => /^(?:continue to payment|continuer vers le paiement|passer au paiement|back|retour|rechercher|search|suchen|buscar|filtrer|filter)$/i.test(s))) return false;
  return !!submit || names.some(s => /^(?:confirm|confirmer|commander|valider|reserver|book|buy now|acheter maintenant|passer la commande|submit|finish|proceed|continue|continuer|next|suivant|validate|ok|finaliser|terminer)$/i.test(s) || stepAction.test(s)) ||
    !names.some(s => /[\p{L}\p{N}]{2}|^[+−-]$/u.test(s));
};
// form.elements omits image inputs. The default submitter can be outside
// the form, and its formaction overrides the form's destination.
const defaultSubmitter = e => {
  if (!e?.form || e.tagName !== 'INPUT' || !['text','email','tel','search','url','password','number','date','month','week','time','datetime-local'].includes(e.type)) return null;
  return [...e.getRootNode().querySelectorAll('button,input[type=submit],input[type=image]')]
    .find(b => b.form === e.form && (b.type === 'submit' || b.type === 'image')) || null;
};
const enterPayment = e => finalPayment(e) || finalPayment(defaultSubmitter(e));
// As `enterPayment`, for Enter in a field.
const enterBooking = e => bookingAsk(e) || bookingAsk(defaultSubmitter(e));
