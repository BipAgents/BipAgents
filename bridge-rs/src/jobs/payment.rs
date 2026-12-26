//! A task may prepare one payment. Only the live approval can ask the person to pay.
//! Keep the reservation on the task across retries, even when the browser has already
//! been released. No cart URL, card details or model text go into this record.

use super::{agent_of, load, save, state_of, task_of_session, writes};
use crate::{config::Config, Dict};
use serde_json::{json, Value};

pub(crate) const REPEAT: &str = "This task already requested a payment. Do not retry, start another purchase or ask for approval. Check the original order status.";
pub(crate) const SEPARATE: &str = "Payment not prepared. The checkout is in a separate browser. No approval was sent. Stop here. Do not rebuild the cart or request another payment.";

#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Block {
    Checkout,
    Card,
    Total,
    Details,
    Approval,
    Declined,
    Unconfirmed,
    /// After the yes: the browser wasn't free, the page came back empty, it would not take the card.
    Browser,
    Page,
    Field,
}

impl Block {
    pub(crate) fn line(self, lang: &str) -> &'static str {
        match (lang, self) {
            ("fr", Self::Checkout) => "Je n’ai pas pu préparer le paiement. Je n’ai pas accès à la page de paiement de cette commande.",
            ("fr", Self::Card) => "Je n’ai pas pu préparer le paiement. Il me faut une carte utilisable pour cet achat.",
            ("fr", Self::Total) => "Je n’ai pas pu préparer le paiement. Il me faut un total vérifiable sur la page du marchand.",
            ("fr", Self::Details) => "Je n’ai pas pu préparer le paiement. Il me manque les détails de la commande ou de la livraison.",
            ("fr", Self::Approval) => "Je n’ai pas pu préparer le paiement. La demande de validation n’a pas pu aboutir.",
            ("fr", Self::Declined) => "Le paiement n’a pas été validé. Je n’ai rien payé.",
            ("fr", Self::Unconfirmed) => "Je n’ai pas pu confirmer le paiement. Vérifie la commande chez le marchand avant de réessayer.",
            ("fr", Self::Browser) => "Le navigateur était occupé au moment de payer. Rien n’est payé. Dis-moi quand réessayer.",
            ("fr", Self::Page) => "La page de paiement s’est vidée en se rouvrant. Rien n’est payé. Prends la main pour finir, ou dis-moi de réessayer.",
            ("fr", Self::Field) => "La page n’a pas laissé entrer la carte. Rien n’est payé. Le reste est rempli : prends la main pour finir.",
            ("de", Self::Checkout) => "Ich konnte die Zahlung nicht vorbereiten. Mir fehlt die Zahlungsseite im Hauptbrowser.",
            ("de", Self::Card) => "Ich konnte die Zahlung nicht vorbereiten. Ich brauche eine gültige Karte für diesen Einkauf.",
            ("de", Self::Total) => "Ich konnte die Zahlung nicht vorbereiten. Ich brauche einen überprüfbaren Gesamtbetrag.",
            ("de", Self::Details) => "Ich konnte die Zahlung nicht vorbereiten. Angaben zur Bestellung oder Lieferung fehlen.",
            ("de", Self::Approval) => "Ich konnte die Zahlung nicht vorbereiten. Die Freigabe ist nicht verfügbar.",
            ("de", Self::Declined) => "Die Zahlung wurde nicht genehmigt. Ich habe nichts bezahlt.",
            ("de", Self::Unconfirmed) => "Ich konnte die Zahlung nicht bestätigen. Prüfe zuerst die Bestellung beim Händler.",
            ("de", Self::Browser) => "Der Browser war beim Bezahlen beschäftigt. Nichts ist bezahlt. Sag mir, wann ich es wieder versuchen soll.",
            ("de", Self::Page) => "Die Zahlungsseite kam leer zurück. Nichts ist bezahlt. Übernimm den Browser, oder sag mir, ich soll es wieder versuchen.",
            ("de", Self::Field) => "Die Seite hat die Karte nicht angenommen. Nichts ist bezahlt. Der Rest ist ausgefüllt: Übernimm den Browser zum Abschließen.",
            ("es", Self::Checkout) => "No pude preparar el pago. Necesito la página de pago en mi navegador principal.",
            ("es", Self::Card) => "No pude preparar el pago. Necesito una tarjeta válida para esta compra.",
            ("es", Self::Total) => "No pude preparar el pago. Necesito un total verificable en la página de la tienda.",
            ("es", Self::Details) => "No pude preparar el pago. Faltan datos del pedido o de la entrega.",
            ("es", Self::Approval) => "No pude preparar el pago. No se pudo obtener la autorización.",
            ("es", Self::Declined) => "No se aprobó el pago. No he pagado nada.",
            ("es", Self::Unconfirmed) => "No pude confirmar el pago. Comprueba primero el pedido en la tienda.",
            ("es", Self::Browser) => "El navegador estaba ocupado al pagar. No se ha pagado nada. Dime cuándo lo intento de nuevo.",
            ("es", Self::Page) => "La página de pago volvió vacía. No se ha pagado nada. Toma el control para terminar, o dime que lo intente de nuevo.",
            ("es", Self::Field) => "La página no dejó escribir la tarjeta. No se ha pagado nada. Lo demás está relleno: toma el control para terminar.",
            ("nl", Self::Checkout) => "Ik kon de betaling niet voorbereiden. De betaalpagina ontbreekt in mijn hoofdbrowser.",
            ("nl", Self::Card) => "Ik kon de betaling niet voorbereiden. Ik heb een geldige kaart nodig voor deze aankoop.",
            ("nl", Self::Total) => "Ik kon de betaling niet voorbereiden. Ik heb een controleerbaar totaalbedrag nodig.",
            ("nl", Self::Details) => "Ik kon de betaling niet voorbereiden. Er ontbreken bestel- of bezorggegevens.",
            ("nl", Self::Approval) => "Ik kon de betaling niet voorbereiden. Goedkeuring is niet beschikbaar.",
            ("nl", Self::Declined) => "De betaling is niet goedgekeurd. Ik heb niets betaald.",
            ("nl", Self::Unconfirmed) => "Ik kon de betaling niet bevestigen. Controleer eerst de bestelling bij de winkel.",
            ("nl", Self::Browser) => "De browser was bezet bij het betalen. Er is niets betaald. Zeg me wanneer ik het opnieuw probeer.",
            ("nl", Self::Page) => "De betaalpagina kwam leeg terug. Er is niets betaald. Neem het over om af te ronden, of zeg dat ik het opnieuw probeer.",
            ("nl", Self::Field) => "De pagina nam de kaart niet aan. Er is niets betaald. De rest is ingevuld: neem het over om af te ronden.",
            (_, Self::Checkout) => "I couldn’t prepare the payment. I need the checkout page in my main browser.",
            (_, Self::Card) => "I couldn’t prepare the payment. I need a card that can be used for this purchase.",
            (_, Self::Total) => "I couldn’t prepare the payment. I need a verifiable total on the shop’s page.",
            (_, Self::Details) => "I couldn’t prepare the payment. I need the order or delivery details.",
            (_, Self::Approval) => "I couldn’t prepare the payment. I couldn’t get approval in the app.",
            (_, Self::Declined) => "The payment wasn’t approved. I haven’t paid anything.",
            (_, Self::Unconfirmed) => "I couldn’t confirm the payment. Check the order with the shop before trying again.",
            (_, Self::Browser) => "The browser was busy when it was time to pay. Nothing is paid. Tell me when to try again.",
            (_, Self::Page) => "The payment page came back empty. Nothing is paid. Take over to finish, or tell me to try again.",
            (_, Self::Field) => "The page wouldn’t take the card. Nothing is paid. The rest is filled in: take over to finish.",
        }
    }
}

pub(super) fn purchase(job: &Dict) -> bool {
    job.get("launched").is_some_and(|origin| origin["purchase"] == true)
}

fn calling_task(config: &Config, agent: &str) -> Option<Dict> {
    let session = crate::runs::CALL_SESSION.try_with(Clone::clone).ok().flatten()?;
    task_of_session(config, agent, &session)
}

/// A separate manual cart would ask the same person to pay twice. Not from a browsing task: it has the agent's browser
/// and its person's next words, as a turn of the conversation had until 23/12, and leaves the same « Panier prêt ».
pub(crate) fn owns_checkout(config: &Config, agent: &str) -> bool {
    calling_task(config, agent)
        .is_some_and(|job| !super::browses(&job) && (purchase(&job) || job.contains_key("task_payment")))
}

/// More for the task (`tell_task`), `over` or under way: what it paid or asked stays on it (`payments`), and one more
/// payment may be asked when its person `spoke`. Never after one whose result is unknown: that one stays the task's only
/// payment. A request still under way is left as it is.
pub(super) fn goes_on(job: &mut Dict, spoke: bool, over: bool) {
    let settled = |p: &Value| paid(p) || p["block"] == json!(Block::Declined);
    if !over && !(spoke && job.get("task_payment").is_some_and(settled)) {
        return;
    }
    let Some(mut last) = job.remove("task_payment") else { return };
    if !last["id"].is_string() && last["handed"] != true {
        return; // nothing was asked of the person
    }
    if spoke && last["block"] != json!(Block::Unconfirmed) {
        let mut all = job.get("payments").and_then(Value::as_array).cloned().unwrap_or_default();
        all.push(last);
        job.insert("payments".into(), Value::Array(all));
    } else {
        last["told"] = json!(true);
        job.insert("task_payment".into(), last);
    }
}

/// A payment of the task went through (its button pressed), before this one if it has several.
fn paid(payment: &Value) -> bool {
    payment["id"].is_string() && payment["block"].is_null()
}

fn paid_before(job: &Dict) -> impl Iterator<Item = &Value> {
    job.get("payments").and_then(Value::as_array).into_iter().flatten().chain(job.get("task_payment")).filter(|p| paid(p))
}

/// What a task that goes on is told of its payments.
pub(super) fn told(job: &Dict) -> &'static str {
    if job.get("task_payment").is_some_and(|p| p["block"] == json!(Block::Unconfirmed)) {
        "\n\nYou asked for a payment here and its result is unknown: never pay again in this task. If it matters, tell \
them to check the order with the shop."
    } else if paid_before(job).next().is_some() {
        "\n\nYou pressed the pay button for what you bought here: never pay for it again, nor offer to, \
unless the shop or the bank refused it. Something else they ask for now (the way back, a second one) can be paid."
    } else {
        ""
    }
}

/// The task's own run asked its person to pay (their approval, or their cart).
pub(super) fn asked(job: &Dict) -> bool {
    job.get("task_payment").is_some_and(|p| {
        p["told"] != true && (p["id"].is_string() || p["handed"] == true || !p["block"].is_null())
    })
}

/// The agent asks for another way to pay in a task that already asked its person once, or that never may.
pub(crate) fn refuses_another(config: &Config, agent: &str) -> bool {
    owns_checkout(config, agent)
        || calling_task(config, agent).is_some_and(|job| job.get("task_payment").is_some_and(|p| p["id"].is_string()))
}

/// The person has the cart of this task (they pay themselves): its report is its own words.
pub(crate) fn handed(config: &Config, agent: &str) {
    let Some(job) = calling_task(config, agent) else { return };
    let _held = writes();
    if let Some(mut latest) = job.get("id").and_then(Value::as_str).and_then(|id| load(config, id)) {
        latest.insert("task_payment".into(), json!({"handed": true}));
        let _ = save(config, &latest);
    }
}

/// Only after the bridge pressed the button can the task report the shop's response.
pub(crate) fn pressed(config: &Config, agent: &str, id: &str) {
    let Some(job) = calling_task(config, agent) else { return };
    let attempt = Attempt { job: Some(job), id: Some(id.to_string()), block: None };
    if !attempt.finish(config) {
        tracing::warn!(agent, "payment confirmation not saved to the calling task");
    }
}

pub(super) fn blocked(job: &Dict) -> Option<Block> {
    serde_json::from_value(job.get("task_payment").filter(|_| asked(job))?.get("block")?.clone()).ok()
}

/// The line of a payment that didn't go through; after one that did, never « nothing paid ».
pub(super) fn blocked_line(job: &Dict, lang: &str) -> Option<&'static str> {
    let line = blocked(job)?.line(lang);
    let first = line.split_inclusive('.').next().unwrap_or(line);
    Some(if blocked(job) == Some(Block::Declined) && paid_before(job).next().is_some() { first } else { line })
}

pub(super) fn controlled_report(job: &Dict) -> bool {
    (purchase(job) && !job.contains_key("task_payment") && !job.contains_key("payments")) || blocked(job).is_some()
}

/// Keep the task's findings verbatim, but never relay a claim that the app sent an approval
/// when the task never called the payment tool.
pub(super) fn without_request(lang: &str, report: &str, why: Option<&str>) -> String {
    let (notice, budget) = match lang {
        "fr" => ("Je n’ai rien payé, aucune demande de paiement n’est partie.", "J’ai atteint la limite de budget de cette tâche."),
        "de" => ("Ich habe nichts bezahlt und keine Zahlungsanfrage gesendet.", "Das Budget für diese Aufgabe ist aufgebraucht."),
        "es" => ("No he pagado nada ni enviado ninguna solicitud de pago.", "He agotado el presupuesto de esta tarea."),
        "nl" => ("Ik heb niets betaald en geen betaalverzoek verstuurd.", "Het budget voor deze taak is op."),
        _ => ("I haven’t paid anything or sent a payment request.", "I reached the budget limit for this task."),
    };
    let mut result = notice.to_string();
    if let Some(reason) = why {
        let line = if reason == super::LIMIT_REASON {
            budget.to_string()
        } else {
            crate::handback::stopped_template(lang, reason, &[])
        };
        result.push_str(&format!("\n\n{line}"));
    }
    let findings: String = report
        .split_inclusive(['.', '!', '?', '\n'])
        .filter(|sentence| {
            let lower = sentence.to_lowercase();
            let mentions = |words: &[&str]| words.iter().any(|word| lower.contains(word));
            let approval = mentions(&[
                "la validation", "validation du paiement", "demande de paiement", "approval", "payment request",
                "freigabe", "zahlungsanfrage", "solicitud de pago", "autorización", "betaalverzoek", "goedkeuring",
            ]);
            let sent = mentions(&["envoy", "transmis", "attend dans", "sent", "waiting in", "gesendet", "enviad", "verstuurd"]);
            !(approval && sent)
        })
        .collect();
    if !findings.trim().is_empty() {
        result.push_str("\n\n");
        result.push_str(findings.trim());
    }
    result
}

pub(crate) struct Attempt {
    job: Option<Dict>,
    id: Option<String>,
    pub block: Option<Block>,
}

impl Attempt {
    /// In a task that leaves no cart to its person (`owns_checkout`).
    pub fn in_task(&self) -> bool {
        self.job.as_ref().is_some_and(|job| !super::browses(job))
    }

    pub fn new(config: &Config, agent: &str) -> Result<Self, &'static str> {
        let job = calling_task(config, agent);
        if job.as_ref().is_some_and(|j| state_of(j) != "running" || j.get("task_payment").is_some_and(|p| p["id"].is_string())) {
            return Err(REPEAT);
        }
        Ok(Self { job, id: None, block: Some(Block::Card) })
    }

    /// Claim immediately before the first approval. An earlier failed page check can
    /// be corrected, but a second call cannot replace an outstanding or answered card.
    pub fn reserve(&mut self, config: &Config, id: &str) -> bool {
        self.block = Some(Block::Approval);
        if !self.update(config, Some(id)) {
            return false;
        }
        self.id = Some(id.to_owned());
        true
    }

    pub fn finish(&self, config: &Config) -> bool {
        self.update(config, None)
    }

    fn update(&self, config: &Config, reserve: Option<&str>) -> bool {
        let Some(job) = &self.job else { return true };
        let _held = writes();
        let Some(mut latest) = job.get("id").and_then(Value::as_str).and_then(|id| load(config, id)) else { return false };
        if state_of(&latest) != "running" || agent_of(&latest) != agent_of(job)
            || latest.get("run_id") != job.get("run_id") || latest.get("session_id") != job.get("session_id")
        {
            return false;
        }
        let record = latest.entry("task_payment").or_insert_with(|| json!({}));
        if record["id"].as_str() != self.id.as_deref() {
            return false;
        }
        if let Some(id) = reserve {
            record["id"] = json!(id);
        }
        record["block"] = json!(self.block);
        save(config, &latest).is_ok()
    }
}
