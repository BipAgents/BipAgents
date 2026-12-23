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
const paymentText = s => s.normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/\s+/g,' ').trim();
const labelPrice = String.raw`(?:\s*[:–-]?\s*[(]?(?:€|£|[$]|eur|usd|gbp)?\s*\d[\d .,]*\s*(?:€|£|[$]|eur|usd|gbp)?[)]?)?$`;
// What pays or orders by its own words, on any page. « Buy now » does in a form: elsewhere it often opens the cart.
const finalPay = new RegExp(String.raw`^(?:(?:commander|confirmer|reserver|valider) et payer|payer(?: maintenant| ma commande| le solde| la facture)?|pay(?: now| (?:bill|invoice|balance))?|(?:confirm|book) and pay|(?:place|submit) (?:your |my )?order|order now|confirm (?:purchase|order)|complete (?:order|purchase)|(?:confirmer|envoyer) (?:la|ma) commande|(?:jetzt )?(?:bezahlen|(?:zahlungspflichtig|kostenpflichtig|verbindlich) (?:bestellen|buchen))|bestellung (?:bestatigen|abschicken|aufgeben)|pagar(?: ahora)?|confirmar pedido|paga ora|conferma ordine|nu betalen|bestelling (?:plaatsen|bevestigen))` + labelPrice, 'i');
const buyNow = /^(?:acheter (?:maintenant|en 1 clic)|buy (?:now|with 1-click)|jetzt kaufen|comprar ahora|acquista ora|nu kopen)$/i;
// Words that also end a booking with nothing to pay now (a table, a visit): `bookingCost` decides.
const finalBooking = new RegExp(String.raw`^(?:confirm (?:your )?(?:booking|reservation)|book now|complete booking|confirmer (?:la|ma) reservation|(?:buchung|reservierung) bestatigen|confirmar (?:la )?reserva|reservering bevestigen|conferma prenotazione)` + labelPrice, 'i');
// Where an order is concluded every button is held but these: going back, looking, changing, an address, a cookie…
const harmless = /^(?:(?:how|comment|wie|como|hoe|come)\b|(?!.*\b(?:pay|payer|bezahlen|pagar|betalen|paga)\b)(?:(?:back|retour|zuruck|volver|terug|indietro|cancel|annuler|abbrechen|cancelar|annuleren|annulla|close|fermer|schliessen|cerrar|sluiten|chiudi|skip|search|rechercher|suchen|buscar|zoeken|cerca|filter|filtrer|filtern|filtrar|voir|afficher|masquer|show|hide|view|see|anzeigen|ver|mostrar|toon|bekijk|mostra|details?|help|aide|hilfe|ayuda|print|imprimer|download|telecharger|modifier|changer|edit|change|andern|bearbeiten|cambiar|editar|wijzigen|modifica|add|ajouter|hinzufugen|anadir|toevoegen|aggiungi|remove|retirer|supprimer|delete|entfernen|eliminar|quitar|verwijderen|rimuovi|appliquer|apply|anwenden|einlosen|aplicar|toepassen|applica|choisir|choose|select|auswahlen|elegir|kies|scegli|cliquez|click|log ?in|sign in|connexion|se connecter|anmelden|inloggen|accedi)\b|(?:continue|continuer|proceed|passer|weiter|continuar|verder|prosegui)\b.* (?:payment|paiement|zahlung|kasse|pago|betaling|pagamento)$|(?!commander|order|bestell|pedir|buy|acheter|kaufen|comprar|book|buchen|reserv).*\b(?:address?|adresse|direccion|indirizzo|adres|delivery|livraison|lieferung|entrega|envio|levering|bezorging|spedizione|shipping|versand|creneau|coordonnees|cookies?|guest|invite|gast|invitado)\b|(?:no|non|nein|nee)(?:,? (?:thanks|thank you|merci|danke|gracias|bedankt|grazie))?$|(?:tout|alle|accept|aceptar|refuser|reject) (?:accepter|refuser|all|akzeptieren|ablehnen|todo|tout)$))/iu;
// … and, before any means of paying shows, going on, sending a request or an account.
const goesOn = /^(?:next|continue|continuer|proceed|suivant|etape|weiter|siguiente|continuar|volgende|verder|ga|avanti|continua|prosegui|poursuivre|(?:send|envoyer|senden|enviar|versturen|invia)(?!.*\b(?:order|commande|bestellung|pedido|bestelling|ordine)\b)|save|enregistrer|speichern|guardar|opslaan|salva|sign|s['’]inscrire|create|creer|erstellen|crear|register|request|demander|anfrage\w*)\b/iu;
// A way to pay by its name, chosen by that name alone; a card is by its digits (« Visa, Mastercard » are the shop's).
const means = String.raw`(?:paypal|apple ?pay|google ?pay|shop pay|amazon pay|klarna|twint|bizum|pix|ideal|bancontact|satispay|wero|sepa\w*|lastschrift|rechnung|vorkasse|nachnahme|uberweisung|virement(?: bancaire)?|cheque|bank transfer|transferencia(?: bancaria)?|bonifico|contrassegno|contra ?reembolso|contre[- ]remboursement|(?:onder )?rembours|cash on delivery|(?:comptant |en especes )?a la livraison)`;
const paying = String.raw`(?:pay|payer|paiement|regler|bezahlen|zahlung|pagar|pago|betalen|betaling|paga)`;
const meansChoice = new RegExp(String.raw`^(?:${paying}\b.{0,20} )?(?:${means}|(?:credit|debit|bank)? ?card|carte|cb|(?:kredit)?karte|tarjeta|carta|en \d ?(?:x|fois))\b`, 'i');
const oneMethod = '(?:mode|moyen) de paiement|payment method|zahlungsart|zahlungsmethode|(?:metodo|forma) d[ei] pag(?:o|amento)|betaalmethode';
const payStep = `(?:${oneMethod}|(?:modes|moyens|options) de paiement(?: disponibles)?|payment (?:methods|options)|(?:metodos|metodi|opciones|formas) d[ei] pag(?:o|amento)|paiement|payment|zahlung|pago|betaling|pagamento)`;
const titled = words => new RegExp(String.raw`^(?:\W*\d\W+)?(?:(?:please |veuillez )?(?:choose|select|choisissez|selectionnez) )?(?:your |a |votre |un )?(?:${words})\W*$`, 'i');
const stepLine = titled(payStep), methodLine = titled(oneMethod);
const meansLine = new RegExp(String.raw`^(?:${payStep} ?: ?)?${means}(?: ?\(.*\))?$`, 'i');
const cardLine = /\b(?:visa|mastercard|amex|maestro)\b[^\d\n]{0,25}(?!(?:19|20)\d\d)\d{4}\b(?! ?[€$£])|\b(?:visa|mastercard|amex|card|carte|karte|tarjeta|cb|iban|lastschrift)\b.{0,30}(?:[*•·x]{2,} ?|(?:ending in|se terminant par|terminada en|endziffern|eindigend op) )\d{4}\b|\bpaypal\W{1,3}[^\s@()]+@[^\s@]+\.\w|\b(?:saved|stored) cards?\b|\bcartes? (?:bancaires? )?enregistrees?\b|\bgespeicherte karte|\btarjeta guardada/i;
const moneySign = String.raw`(?:\p{Sc}|zł|\b(?:eur|euros?|usd|gbp|chf|cad|aud|nzd|sgd|hkd|sek|nok|dkk|isk|pln|czk|huf|ron|lei|bgn|rsd|jpy|yen|cny|rmb|krw|twd|thb|baht|vnd|idr|myr|php|inr|ils|aed|sar|qar|tl|mad|dhs?|dirhams?|tnd|dzd|egp|zar|xof|xaf|fcfa|brl|reais|mxn|ars|clp|pesos?|rub|uah|kr|dollars?|pounds?|francs?)\b)`;
const moneyNumber = String.raw`(?:\d{1,3}(?:[ .,'’]\d{3})+(?:[.,]\d{1,2})?|\d+(?:[.,]\d{1,2})?)(?!\d)`;
const moneyAmount = `(?:${moneySign} ?${moneyNumber}|${moneyNumber} ?${moneySign})`;
const amounts = text => [...text.matchAll(new RegExp(moneyAmount, 'giu'))];
// Whether one of these amounts of `text` is named by `words`: page_total.rs' own, `totalWords` and `toPayWords`.
const named = (text, found, words) => {
  const before = new RegExp(String.raw`(?<!\p{L})(?:${words}).{0,45}$`, 'iu'), after = new RegExp(String.raw`^.{0,20}(?<!\p{L})(?:${words})`, 'iu');
  return found.some(m => before.test(text.slice(Math.max(0, m.index - 60), m.index)) || after.test(text.slice(m.index + m[0].length, m.index + m[0].length + 40)));
};
const shownHere = e => e.getClientRects().length && e.checkVisibility({visibilityProperty:true});
// All the person can read here and its fields, open components and this site's own frames included.
const readAll = () => {
  const fields = [], texts = [];
  const read = (from, text) => {
    texts.push(text || '');
    fields.push(...from.querySelectorAll('input,select,textarea,iframe,frame,[role=radio]'));
    for (const e of from.querySelectorAll('*')) if (e.shadowRoot) read(e.shadowRoot, [...e.shadowRoot.children].map(c => c.innerText || '').join('\n'));
    for (const e of from.querySelectorAll('iframe,frame')) {
      let inner = null;
      try { inner = shownHere(e) && e.contentDocument; } catch {}
      if (inner?.body) read(inner, inner.body.innerText);
    }
  };
  read(document, document.body?.innerText);
  return {fields, texts};
};
const reach = 'tel|phone|telephone|(?<!mail )address|adresse(?! (?:e-?mail|mail|electronique))|postal-code';
const isContact = (e, words = `^name\\b|\\b(?:given-name|family-name|first.?name|last.?name|prenom|nom|surname|e-?mail|${reach})`) => shownHere(e) && !/^(?:checkbox|radio)$/.test(e.type) && new RegExp(`(?:${words})\\b`, 'i').test(
  paymentText([e.autocomplete,e.name,e.type,e.placeholder,e.getAttribute('aria-label'),e.labels?.[0]?.innerText].join(' ')));
const isTitle = 'h1,h2,h3,legend,[role=heading],[aria-current=step]';
const wordsOf = e => paymentText(e.innerText || e.value || '');
// Whether this page is where an order is concluded, by what it holds: 'pay', a means of paying (a card's field, a card
// kept, a way chosen or to choose, a button that pays); before any means shows, 'who', who buys is asked beside a
// price, or 'due', an amount to pay is said. '' anywhere else, or 'button' beside one that pays and no price: nothing
// more is held. A footer, a menu, a link's words never count, nor a list of the ways a shop takes; a cart is still
// edited, an order with its number is made.
const orderStep = (isField = paymentField) => {
  const {fields, texts} = readAll();
  for (const e of document.querySelectorAll('footer:not(main *,section *,article *,form *),[role=contentinfo],nav,[role=navigation],a[href]')) {
    // A step of the order, a link which opens nothing else, a bar with the total: the page's own.
    if (!/pa(?:ie|y|g)|zahl|betaal|car[dt]|visa/i.test(e.textContent) || (e.matches('a[href]') ? e.closest('ol') || !/^https?:$/.test(e.protocol) ||
      e.href.split('#')[0] === document.URL.split('#')[0] : e.querySelector('[aria-current=step]'))) continue;
    const words = e.innerText || '', at = words ? texts[0].lastIndexOf(words) : -1, text = paymentText(words);
    if (at >= 0 && !named(text, amounts(text), totalWords)) texts[0] = texts[0].slice(0, at) + '\n' + texts[0].slice(at + words.length);
  }
  const lines = texts.join('\n').split('\n').map(paymentText).filter(Boolean), text = lines.join(' '), prices = amounts(text);
  const all = selector => [...document.querySelectorAll(selector)].filter(shownHere), titles = all(isTitle + ',a[href^="#"]');
  const buttons = all('button,[role=button],input[type=submit],input[type=button],[role=spinbutton],a[href^="#"]');
  const step = lines.some(l => stepLine.test(l)), buyer = fields.filter(e => e.matches('input,textarea') && isContact(e)).length > 1;
  const listed = i => (lines.slice(i, i + 4).join(' ').match(/\b(?:visa|mastercard|amex|cb|card|carte|cheques?|especes|efectivo|contant|paypal|klarna|ideal)\b/gi) || []).length > 1;
  const asked = e => e.matches('select,[role=radio],[type=radio]') && [e, ...e.labels || []].some(shownHere) &&
    (/^payment|payment[-_ ]?(?:method|option|type)|\b(?:mode|moyen)s? de paiement/i.test(paymentText(e.name + ' ' + e.getAttribute('aria-label'))) ||
      ((step || prices.length) && e.localName !== 'select' && meansChoice.test(wordsOf(e.labels?.[0] || e))));
  if (fields.some(e => ((isField(e) || /\biban\b/i.test(e.name + ' ' + e.labels?.[0]?.innerText)) && shownHere(e)) || asked(e))) return 'pay';
  if (buttons.some(e => finalPay.test(wordsOf(e)))) return prices.length ? 'pay' : 'button';
  if (titles.some(e => /\b(?:commande|order|bestellung|pedido|bestelling|ordine|reservation|booking)\b.{0,12}(?:n[°º]|no\.?|nr\.?|#|num\w*) ?:? ?\S*\d{3}/i.test(wordsOf(e)))) return '';
  if (lines.some((l, i) => cardLine.test(l) || (meansLine.test(l) && !listed(Math.max(0, i - 1)) &&
    [l.split(':')[0], ...lines.slice(Math.max(0, i - 2), i)].some(b => stepLine.test(b))))) return 'pay';
  if (buttons.some(e => e.matches('[role=spinbutton]') || /^[+−-]$/.test(wordsOf(e))) ||
      fields.some(e => (e.type === 'number' || /qty|quanti/i.test(e.name)) && shownHere(e))) return buyer && prices.length ? 'who' : '';
  if ((step && buttons.some(e => meansChoice.test(wordsOf(e)))) || (prices.length && titles.some(e => {
    const words = wordsOf(e), at = lines.indexOf(words);
    return at >= 0 && !listed(at) && (methodLine.test(words) || ((buyer || e.matches('h1,[aria-current=step]')) && stepLine.test(words)));
  }))) return 'pay';
  if (!prices.length) return '';
  return buyer ? 'who' : new RegExp(String.raw`(?<!\p{L})(?:${toPayWords})\W{0,6}${moneyAmount}`, 'iu').test(text) &&
    !titles.some(e => /\b(?:panier|cart|basket|bag|sac|warenkorb|carrito|cesta|winkelwagen|carrello)\b/i.test(wordsOf(e))) ? 'due' : '';
};
const freeBooking = /(?<!\b(?:no|not|non|pas|keine?|sans) )\b(?:reservation(?: est| sera)?(?: (?:entierement|totalement|toujours|100 ?%))? gratuite|reserve[rz] gratuitement|(?:booking|reservation) is (?:completely |always )?free|free (?:booking|reservation)|(?:book|reserve) for free|kostenlose? (?:reservier|buch)\w*|reserva(?:cion)? gratuita|reservar gratis|gratis reserver\w*|prenotazione gratuita)\b(?! (?:cancel|change|annul|modif))/i;
// What confirming a booking may cost, from everything the person can read here: `pay` (a price to pay, a card, a
// payment step: a payment like any other), else `ask`: the person answers a card first (booking_ok.rs), for this page
// and these amounts (`bookingOk`, from the bridge). Never pressed on the page's own « free »: words can always cost
// something not read here (review of 22/12: 35 invented pages of 42).
const bookingCost = (button, names) => {
  if (button.ownerDocument !== document || window !== top || button.getRootNode().mode === 'closed' ||
      names.some(s => amounts(s).length) || ['pay','button'].includes(orderStep())) return {state:'pay'};
  const text = paymentText(readAll().texts.join('\n')), found = amounts(text);
  // « 45 ,00 € » drawn in pieces is no zero.
  const costs = found.filter(m => /[1-9]/.test(m[0]) || /[\d.,] ?$/.test(text.slice(Math.max(0, m.index - 2), m.index)));
  const prices = [...new Set(costs.map(m => m[0]))];
  const words = `(?:${totalWords}|${toPayWords})`;
  const step = [...document.querySelectorAll(isTitle)].some(h => stepLine.test(wordsOf(h)) && shownHere(h));
  if (step || named(text, costs, words) || (prices.length && !freeBooking.test(text))) return {state:'pay'};
  // « Total : 120 » in a money not known here: said to the person.
  prices.push(...[...text.matchAll(new RegExp(String.raw`(?<!\p{L})${words}\P{Nd}{0,15}\d[\d .,]*`, 'giu'))].map(m => m[0].trim()).filter(s => /[1-9]/.test(s)));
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
// Whether pressing `e` may commit the person: by its own words, else where an order is concluded (`step`: `orderStep`'s).
const finalPayment = (e, step = '', axName = '') => {
  const button = paymentButton(e);
  if (!button) return false;
  // A hosted checkout often starts with a link labelled "Pay". Keep guarding
  // scripted buttons and placeholder links which do not open another page.
  const raw = (button.getAttribute('href') || '').trim();
  if (button.matches('a[href]') && raw && !raw.startsWith('#') && /^https?:$/.test(button.protocol) &&
      button.href.split('#')[0] !== button.ownerDocument.URL.split('#')[0] && !button.hasAttribute('onclick')) return false;
  if (!button.form && button.matches('[role=tab],[role=radio],[role=option]')) return false;
  const submit = button.form && (button.type === 'submit' || button.type === 'image');
  const names = paymentLabels(button).concat(axName).map(paymentText).filter(Boolean);
  if (names.some(s => finalPay.test(s) || (submit && buyNow.test(s)))) return true;
  if (names.some(s => finalBooking.test(s))) {
    const {state, booking} = bookingCost(button, names);
    if (state === 'pay' || !booking.ok) return true;
  }
  if (!step || step === 'button' || button.matches('[aria-expanded],[aria-haspopup]') || (!submit &&
      button.matches('[aria-pressed],[aria-checked],[aria-selected],[role=listbox] *,[role=grid] *,[role=menu] *,[role=radiogroup] *'))) return false;
  // A search, a code: a form of its own, with one button and neither who buys nor how.
  const typed = [...button.form?.querySelectorAll('input:not([type=hidden],[type=submit],[type=image],[type=button])') || []];
  if (typed.length === 1 && button.form.querySelectorAll('button:not([type=button]),[type=submit],[type=image]').length === 1 && /^(?:q|query|search)\b|search|coupon|promo|voucher|gutschein|rabatt|descuento|korting/i.test(typed[0].name + ' ' + typed[0].type + ' ' + typed[0].placeholder)) return false;
  // Where details are asked, only what sends where to reach the buyer: not a newsletter, nor one of the details (« Madame »).
  if (step === 'who') {
    const form = button.form ?? button.closest('form'), own = [...button.getRootNode().querySelectorAll('input,textarea')].filter(e => e.form === form && isContact(e));
    if (own.length < 2 || !own.some(e => isContact(e, `\\b(?:${reach})`)) ||
      (!submit && !(own.at(-1).compareDocumentPosition(button) & Node.DOCUMENT_POSITION_FOLLOWING))) return false;
  }
  if (names.some(s => /^(?:[+−-]|\d{1,2})$/.test(s))) return false;   // a quantity, a day
  const said = names.filter(s => /\p{L}{3}/u.test(s));
  return said.length ? !said.every(s => !amounts(s).length && (harmless.test(s) || (step !== 'pay' && goesOn.test(s)) ||
    (!submit && !/\d{4}/.test(s) && (meansChoice.test(s) || stepLine.test(s))))) : step === 'pay';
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
