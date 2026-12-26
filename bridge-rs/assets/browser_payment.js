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
const buyNow = /^(?:(?:acheter|commander) (?:maintenant|en 1[- ]clic)|buy (?:now|with 1-click)|jetzt kaufen|comprar ahora|acquista ora|nu kopen)$/i;
// Words that end a booking, with something to pay now or not: `bookingPays` decides.
const finalBooking = new RegExp(String.raw`^(?:confirm (?:your )?(?:booking|reservation)|book now|complete booking|confirmer (?:la|ma) reservation|(?:buchung|reservierung) bestatigen|confirmar (?:la )?reserva|reservering bevestigen|conferma prenotazione)` + labelPrice, 'i');
// What orders, books, pays or subscribes, among other words: verbs, then their nouns too (« Voir ma commande » only looks).
const pays = 'pay|payer|regler|bezahlen|zahlen|pagar|paga|betalen|afrekenen';
const verbs = `${pays}|commander|commandez|order now|(?:and|&) (?:place|order|pay)|bestellen|kaufen|buy|acheter|comprar|pedir|kopen|(?:change|switch|update|upgrade|modifier|changer|mettre)\\b.* (?:plan|forfait|formule|offre|niveau)|(?:abonn|subscri|suscri)\\w*`;
const orders = new RegExp(String.raw`\b(?:${verbs}|(?:command|order|bestel|pedi[dr]|buy|achet|purchas|kauf|kopen|compra|acquist|book(?!mark)|buch|reserv|prenot|donate|spende)\w*(?<!s)|ordin[aei])\b`, 'i');
const confirms = new RegExp(String.raw`^(?:confirm|confirmer|valider|bestatigen|confirmar|bevestigen|conferma|submit|accept\w* (?!all|tout|cookies).+)$|\bpayment$|\b(?:${pays})\b`, 'i');
const goesOn = /^(?:next|continu|proceed|poursui|suivant|weiter|verder|request|demand)/i;
// Where an order is concluded every button is held but these: going back, looking, changing, keeping, an address, an hour…
const harmless = new RegExp(String.raw`^(?:(?:how|comment|wie|como|hoe|come)\b|(?!.*\b(?:${verbs})\b)(?:(?:back|retour|return|retourner|track|suivre|zuruck|volver|terug|indietro|cancel|annuler|cancelar|annulla|close|fermer|cerrar|sluiten|chiudi|skip|search|rechercher|buscar|cerca|filter|filtrer|filtrar|voir|afficher|masquer|show|hide|view|see|ver|mostrar|toon|bekijk|mostra|details?|help|aide|hilfe|ayuda|print|imprimer|download|telecharger|modifier|changer|edit|change|update|mettre|cambiar|editar|modifica|add|ajouter|anadir|aggiungi|remove|retirer|supprimer|delete|eliminar|quitar|rimuovi|appliquer|apply|aplicar|applica|choisir|choose|select|elegir|kies|scegli|click (?:&|and|et) collect|log ?(?:in|out)|sign (?:in|out)|connexion|se (?:de)?connecter|accedi|(?:save|enregistrer|guardar|salva)(?!.* (?:and|et|y|e|&) ))\b|.*\b(?:andern|bearbeiten|anzeigen|hinzufugen|entfernen|anwenden|einlosen|auswahlen|suchen|filtern|speichern|abbrechen|schliessen|anmelden|abmelden|zoeken|wijzigen|toevoegen|verwijderen|toepassen|opslaan|annuleren|inloggen)$|(?:continue|continuer|proceed|passer|weiter|continuar|verder|prosegui)\b.* (?:payment|paiement|zahlung|kasse|pago|betaling|pagamento)$|(?!.*${orders.source}|(?:confirm|valid)\w* .*\d).*\b(?:address?|adresse|direccion|indirizzo|adres|delivery|livraison|lieferung|entrega|envio|levering|bezorging|spedizione|shipping|versand|creneau|options?|\d+ ?(?:h|am|pm)|\d+:\d\d|coordonnees|cookies?|codes?|guest|invite|gast|invitado)\b|(?:no|non|nein|nee)(?:,? (?:thanks|thank you|merci|danke|gracias|bedankt|grazie))?$|(?:tout|alle|accept|aceptar|refuser|reject) (?:accepter|refuser|all|akzeptieren|ablehnen|todo|tout)$))`, 'iu');
// A way to pay by its name, chosen by that name alone; a card is by its digits (« Visa, Mastercard » are the shop's).
const means = String.raw`(?:paypal|apple ?pay|google ?pay|shop pay|amazon pay|klarna|twint|bizum|pix|ideal|bancontact|satispay|wero|sepa\w*|lastschrift|rechnung|vorkasse|nachnahme|uberweisung|virement(?: bancaire)?|cheque|bank transfer|transferencia(?: bancaria)?|bonifico|contrassegno|contra ?reembolso|contre[- ]remboursement|(?:onder )?rembours|cash on delivery|(?:comptant |en especes )?a la livraison)`;
const paying = String.raw`(?:pay|payer|paiement|regler|bezahlen|zahlung|pagar|pago|betalen|betaling|paga)`;
const meansChoice = new RegExp(String.raw`^(?:${paying}\b(?: [a-z]+)? )?(?:${means}|(?:credit|debit|bank)? ?card|carte|cb|(?:kredit)?karte|tarjeta|carta|en \d ?(?:x|fois))\b`, 'i');
const cardWay = new RegExp(String.raw`^(?:${paying}\b(?: [a-z]+)? )?(?:(?:credit|debit|bank)? ?card|carte|cb|(?:kredit)?karte|tarjeta|carta)\b`, 'i');
const oneMethod = '(?:mode|moyen) de paiement|payment method|zahlungsart|zahlungsmethode|(?:metodo|forma) d[ei] pag(?:o|amento)|betaalmethode';
const payStep = `(?:${oneMethod}|(?:modes|moyens|options) de paiement(?: disponibles)?|payment (?:methods|options)|(?:metodos|metodi|opciones|formas) d[ei] pag(?:o|amento)|paiement|payment|zahlung|pago|betaling|pagamento)`;
const titled = words => new RegExp(String.raw`^(?:\W*\d\W+)?(?:(?:please |veuillez )?(?:choose|select|choisissez|selectionnez) )?(?:your |a |votre |un )?(?:${words})\W*$`, 'i');
const stepLine = titled(payStep), methodLine = titled(oneMethod);
const meansLine = new RegExp(String.raw`^(?:${payStep} ?: ?)?${means}(?: ?\(.*\))?$`, 'i');
const cardLine = /\b(?:visa|mastercard|amex|maestro)\b[^\d\n]{0,25}(?!(?:19|20)\d\d)\d{4}\b(?! ?[€$£])|\b(?:visa|mastercard|amex|card|carte|karte|tarjeta|cb|iban|lastschrift)\b.{0,30}(?:[*•·x]{2,} ?|(?:ending in|se terminant par|terminada en|endziffern|eindigend op) )\d{4}\b|\bpaypal\W{1,3}[^\s@()]+@[^\s@]+\.\w|\b(?:saved|stored) cards?\b|\bcartes? (?:bancaires? )?enregistrees?\b|\bgespeicherte karte|\btarjeta guardada/i;
// An account kept, by its shape in any language: « •••• 4242 », « FR76 •••• 0189 ».
const keptLine = /[*•·]{2,} ?\d{4}\b/;
const moneySign = String.raw`(?:\p{Sc}|zł|\b(?:eur|euros?|usd|gbp|chf|cad|aud|nzd|sgd|hkd|sek|nok|dkk|isk|pln|czk|kc|huf|ron|lei|bgn|rsd|jpy|yen|cny|rmb|krw|twd|thb|baht|vnd|idr|myr|php|inr|ils|aed|sar|qar|tl|mad|dhs?|dirhams?|tnd|dzd|egp|zar|xof|xaf|fcfa|brl|reais|mxn|ars|clp|pesos?|rub|uah|kr|dollars?|pounds?|francs?)\b)`;
const moneyNumber = String.raw`(?:\d{1,3}(?:[ .,'’]\d{3})+(?:[.,]\d{1,2})?|\d+(?:[.,]\d{1,2})?)(?!\d)`;
const moneyAmount = `(?:${moneySign} ?${moneyNumber}|${moneyNumber} ?${moneySign})`;
const amounts = text => [...text.matchAll(new RegExp(moneyAmount, 'giu'))];
// Whether one of these amounts of `text` is named by `words`: page_total.rs' own, `totalWords` and `toPayWords`.
const named = (text, found, words) => {
  const before = new RegExp(String.raw`(?<!\p{L})(?:${words}).{0,45}$`, 'iu'), after = new RegExp(String.raw`^.{0,20}(?<!\p{L})(?:${words})`, 'iu');
  return found.some(m => before.test(text.slice(Math.max(0, m.index - 60), m.index)) || after.test(text.slice(m.index + m[0].length, m.index + m[0].length + 40)));
};
const shownHere = e => e.getClientRects().length && e.checkVisibility({visibilityProperty:true});
// All the person can read here, and where: open components and this site's own frames included.
const readAll = () => {
  const roots = [], texts = [];
  const read = (from, text) => {
    roots.push(from); texts.push(text || '');
    for (const e of from.querySelectorAll('*')) if (e.shadowRoot) read(e.shadowRoot, [...e.shadowRoot.children].map(c => c.innerText || '').join('\n'));
    for (const e of from.querySelectorAll('iframe,frame')) {
      let inner = null;
      try { inner = shownHere(e) && e.contentDocument; } catch {}
      if (inner?.body) read(inner, inner.body.innerText);
    }
  };
  read(document, document.body?.innerText);
  return {roots, texts};
};
const reach = 'tel|phone|telephone|(?<!mail )address|(?<!mail[- ])adresse(?! (?:e-?mail|mail|electronique|de courriel))|postal-code|postcode|zip';
const isContact = (e, words = `^name\\b|\\b(?:given-name|family-name|first.?name|last.?name|prenom|nom|surname|e-?mail|${reach})`) => shownHere(e) && !/^(?:checkbox|radio)$/.test(e.type) && new RegExp(`(?:${words})\\b`, 'i').test(
  paymentText([e.autocomplete,e.name,e.type,e.placeholder,e.getAttribute('aria-label'),e.labels?.[0]?.innerText].join(' ')));
const isTitle = 'h1,h2,h3,legend,[role=heading],[aria-current=step]';
const wordsOf = e => paymentText(e.innerText || e.value || '');
const aside = 'footer:not(main *,section *,article *,form *),[role=contentinfo],nav,[role=navigation]';
// Whether this page is where an order is concluded, by what it holds (`step`): 'pay', a means of paying (a card's field,
// a card kept, a way chosen, a button that pays); 'open', a way still to choose, or a card with no field here: its form
// comes next; 'due', an amount to pay, or a card kept with no price or
// already charged; 'who', who buys is asked beside a price; 'made', an order with its number; 'button', one that pays
// and no price; '' anywhere else. A footer, a menu, a link's words never count, nor a list of the ways a shop takes; a
// cart is still edited. With it, all the page's words (`text`), whether a title says « Paiement » (`titled`), a card or an account is `kept`.
const readPage = (isField = paymentField) => {
  const {roots, texts} = readAll(), whole = paymentText(texts.join('\n'));
  roots.forEach((root, i) => root.querySelectorAll(aside + ',a[href]').forEach(e => {
    // A step of the order, a link which opens nothing else, a bar with the total: the page's own.
    if (!/pa(?:ie|y|g)|zahl|betaal|car[dt]|visa/i.test(e.textContent) || (e.matches('a[href]') ? e.closest('ol') || !/^https?:$/.test(e.protocol) ||
      e.href.split('#')[0] === e.ownerDocument.URL.split('#')[0] : e.querySelector('[aria-current=step]')) || e.parentElement?.closest(aside)) return;
    const words = e.innerText || '', at = words ? texts[i].lastIndexOf(words) : -1, text = paymentText(words);
    if (at >= 0 && !(/\d{4}/.test(text) && (cardLine.test(text) || keptLine.test(text))) && !named(text, amounts(text), totalWords)) texts[i] = texts[i].slice(0, at) + '\n' + texts[i].slice(at + words.length);
  }));
  const lines = texts.join('\n').split('\n').map(paymentText).filter(Boolean), text = lines.join(' '), prices = amounts(text);
  const every = selector => roots.flatMap(r => [...r.querySelectorAll(selector)]), all = selector => every(selector).filter(shownHere);
  const titles = all(isTitle + ',a[href^="#"]'), titled = titles.some(e => e.matches(isTitle) && stepLine.test(wordsOf(e)) && !e.closest(aside));
  const buttons = all('button,[role=button],input[type=submit],input[type=button],[role=spinbutton],a[href^="#"]');
  const words = lines.some(l => stepLine.test(l)), buyer = all('input,textarea').filter(e => isContact(e));
  const listed = i => (lines.slice(i, i + 4).join(' ').match(/\b(?:visa|mastercard|amex|cb|card|carte|cheques?|especes|efectivo|contant|paypal|klarna|ideal)\b/gi) || []).length > 1;
  const asked = e => [e, ...e.labels || []].some(shownHere) &&
    (/^pay|payment[-_ ]?(?:method|option|type)|\b(?:mode|moyen)s? de paiement/i.test(paymentText(e.name + ' ' + e.getAttribute('aria-label'))) ||
      ((words || prices.length) && e.localName !== 'select' && meansChoice.test(wordsOf(e.labels?.[0] || e))));
  const kept = lines.filter(l => cardLine.test(l) || (prices.length && keptLine.test(l)));
  const step = () => {
    if (all('input,select,textarea,iframe,frame').some(e => isField(e) || /\biban\b/i.test(e.name + ' ' + e.labels?.[0]?.innerText))) return 'pay';
    const ways = every('select,[role=radio],[type=radio]').filter(asked);
    if (ways.length) return kept.length || ways.some(e => e.matches('select,:checked,[aria-checked=true]') && !cardWay.test(wordsOf(e.labels?.[0] || e))) ? 'pay' : 'open';
    if (buttons.some(e => finalPay.test(wordsOf(e)))) return prices.length ? 'pay' : 'button';
    if (titles.some(e => /^(?:merci(?! de)|thank you|vielen dank|danke|gracias|bedankt|grazie)\b.*\b(?:commande|achat|reservation|order|purchase|booking|bestellung|buchung|pedido|compra|reserva|bestelling|ordine|acquisto)\b|\b(?:commande|order|bestellung|pedido|bestelling|ordine|reservation|booking)\b.{0,12}(?:n[°º]|no\.?|nr\.?|#|num\w*) ?:? ?\S*\d{3}/i.test(wordsOf(e)))) return 'made';
    if (kept.length) return prices.length && kept.some(l => !amounts(l).length) ? 'pay' : 'due';
    if (lines.some((l, i) => meansLine.test(l) && !listed(Math.max(0, i - 1)) &&
      [l.split(':')[0], ...lines.slice(Math.max(0, i - 2), i)].some(b => stepLine.test(b)))) return 'pay';
    const who = prices.length && buyer.length > 1 && buyer.some(e => isContact(e, `\\b(?:${reach})`)) ? 'who' : '';
    if (!who && (buttons.some(e => e.matches('[role=spinbutton]') || /^[+−-]$/.test(wordsOf(e))) ||
        all('input,select').some(e => e.type === 'number' || /qty|quanti/i.test(e.name)))) return '';
    if ((words && buttons.some(e => meansChoice.test(wordsOf(e)))) || (prices.length && titles.some(e => {
      const title = wordsOf(e), at = lines.indexOf(title);
      return at >= 0 && !listed(at) && (methodLine.test(title) || ((buyer.length > 1 || e.matches('h1,[aria-current=step]')) && stepLine.test(title)));
    }))) return 'open';
    return who || (new RegExp(String.raw`(?<!\p{L})(?:${toPayWords})\W{0,6}${moneyAmount}`, 'iu').test(text) &&
      !titles.some(e => /\b(?:panier|cart|basket|bag|sac|warenkorb|carrito|cesta|winkelwagen|carrello)\b/i.test(wordsOf(e))) ? 'due' : '');
  };
  return {step:step(), text:whole, titled, kept:kept.length > 0};
};
const freeBooking = /(?<!\b(?:no|not|non|pas|keine?|sans) )\b(?:reservation(?: est| sera)?(?: (?:entierement|totalement|toujours|100 ?%))? gratuite|reserve[rz] gratuitement|(?:booking|reservation) is (?:completely |always )?free|free (?:booking|reservation)|(?:book|reserve) for free|kostenlose? (?:reservier|buch)\w*|reserva(?:cion)? gratuita|reservar gratis|gratis reserver\w*|prenotazione gratuita)\b(?! (?:cancel|change|annul|modif))/i;
// What books: « Réserver une table », « Termin buchen »; not what orders, pays or only looks.
const books = new RegExp(String.raw`^(?!(?:next|continu|proceed|suivant|weiter|verder|request|demand)|.*\b(?:${verbs}|kostenpflichtig)\b).*\b(?:(?:reserv|prenot|book(?!mark)|buch)\w*|rendez-vous|termin|cita|appointment)\b`, 'i');
const isBooking = names => names.some(s => books.test(s) && !harmless.test(s));
// A link to another page.
const opensPage = button => {
  const raw = (button.getAttribute('href') || '').trim();
  return button.matches('a[href]') && raw && !raw.startsWith('#') && /^https?:$/.test(button.protocol) &&
    button.href.split('#')[0] !== button.ownerDocument.URL.split('#')[0] && !button.hasAttribute('onclick');
};
// Where `e` ends a booking (who comes is asked, or it confirms): what its form has chosen (a day, an hour, how many) and the
// page's prices, for the agent to read before the press (browser_mcp.rs `check_click`); null for any other.
const bookingSends = e => {
  const button = paymentButton(e), names = button ? paymentLabels(button).map(paymentText) : [], at = button?.form || button?.getRootNode();
  if (!isBooking(names) || opensPage(button) || !(names.some(s => finalBooking.test(s)) || [...at.querySelectorAll('input,textarea')].some(f => (!f.form || f.form === button.form) && isContact(f)))) return null;
  const {step, text} = readPage();
  if (step === 'pay') return null;   // held as a payment
  const chosen = [...at.querySelectorAll('select,[type=radio]:checked,[type=date],[type=time],[type=datetime-local],[type=number],[aria-pressed=true],[aria-checked=true],[aria-selected=true]')]
    .filter(f => [f, ...f.labels || []].some(shownHere)).map(f => f.selectedOptions?.[0]?.text || (f.type === 'radio' && f.labels[0]?.innerText) || f.value || f.innerText || '');
  return [...new Set([...chosen, ...amounts(text).map(m => m[0])].map(s => s.replace(/\s+/g, ' ').trim()).filter(Boolean))].join(', ').slice(0, 300) || 'see the page';
};
// Whether this field is in a booking's own form: the person's details go there with no card (contact_sites.rs).
const bookingForm = e => [...(e.form || e.getRootNode()).querySelectorAll('button,[role=button],input[type=submit]')]
  .some(b => isBooking(paymentLabels(b, false).map(paymentText)));
// Whether this button of a booking may commit to pay: where a means of paying is in place (else the card's page comes
// next, and pay_with_card asks there: Alex, 26/12); one that confirms, also on a price in its words, a total, a price
// beside nobody to name.
const bookingPays = (button, names) => {
  const {step, text, titled, kept} = readPage(), who = step === 'who';
  if (step === 'pay' || kept || button.getRootNode().mode === 'closed') return true;
  if (!names.some(s => finalBooking.test(s) && !/^book now/i.test(s))) return false;
  // « 45 ,00 € » drawn in pieces is no zero.
  const costs = amounts(text).filter(m => /[1-9]/.test(m[0]) || /[\d.,] ?$/.test(text.slice(Math.max(0, m.index - 2), m.index)));
  return titled || ['open','button'].includes(step) ||
    names.some(s => amounts(s).length) || named(text, costs, `${totalWords}|${toPayWords}`) || (costs.length > 0 && !who && !freeBooking.test(text));
};
// Whether pressing `e` may commit the person: by its own words, else where an order is concluded (`step`: `readPage`'s).
const finalPayment = (e, step = '', axName = '') => {
  const button = paymentButton(e);
  if (!button) return false;
  // A hosted checkout often starts with a link labelled "Pay". Keep guarding
  // scripted buttons and placeholder links which do not open another page.
  if (opensPage(button)) return false;
  if (!button.form && button.matches('[role=tab],[role=radio],[role=option]')) return false;
  const submit = button.form && (button.type === 'submit' || button.type === 'image');
  const names = paymentLabels(button).concat(axName).map(paymentText).filter(Boolean);
  if (names.some(s => finalPay.test(s) || (submit && buyNow.test(s)))) return true;
  if (isBooking(names)) return step === 'pay' || bookingPays(button, names);   // nothing to pay now: the agent's rules say when (jobs.rs)
  if (step === 'open' && names.some(s => goesOn.test(s)) && !names.some(s => orders.test(s) || amounts(s).length)) return false;
  // Before the means of paying, who travels goes on whatever the button's word, but not when it orders.
  if (['who','due','made'].includes(step)) return names.some(s => !harmless.test(s) && !goesOn.test(s) &&
    ((step !== 'who' && confirms.test(s)) || (orders.test(s) && (step !== 'made' || /^(?:confirm|valid|finali|complet|abschlie)/i.test(s)))));
  if (!['pay','open'].includes(step) || button.matches('[aria-expanded],[aria-haspopup]') || (!submit &&
      button.matches('[aria-pressed],[aria-checked],[aria-selected],[role=listbox] *,[role=grid] *,[role=menu] *,[role=radiogroup] *'))) return false;
  // A search, a code: a form of its own, with one button and neither who buys nor how.
  const typed = [...button.form?.querySelectorAll('input:not([type=hidden],[type=submit],[type=image],[type=button])') || []];
  if (typed.length === 1 && button.form.querySelectorAll('button:not([type=button]),[type=submit],[type=image]').length === 1 && !names.some(s => orders.test(s)) && /^(?:q|query|search)\b|search|coupon|promo|voucher|gutschein|rabatt|descuento|korting/i.test(typed[0].name + ' ' + typed[0].type + ' ' + typed[0].placeholder)) return false;
  if (/^(?:[+−-]|\d{1,2})$/.test(wordsOf(button))) return false;   // a quantity, a day
  const said = names.filter(s => /\p{L}{3}/u.test(s));
  return !said.length || !said.every(s => !amounts(s).length && (harmless.test(s) ||
    (!submit && !/\d{4}| (?:and|und|et|y|&) /.test(s) && (meansChoice.test(s) || stepLine.test(s)))));
};
// form.elements omits image inputs. The default submitter can be outside
// the form, and its formaction overrides the form's destination.
const defaultSubmitter = e => {
  if (!e?.form || e.tagName !== 'INPUT' || !['text','email','tel','search','url','password','number','date','month','week','time','datetime-local'].includes(e.type)) return null;
  return [...e.getRootNode().querySelectorAll('button,input[type=submit],input[type=image]')]
    .find(b => b.form === e.form && (b.type === 'submit' || b.type === 'image')) || null;
};
const enterPayment = e => finalPayment(e) || finalPayment(defaultSubmitter(e));
