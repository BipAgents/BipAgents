# Carte de couverture des parcours critiques (07/12)

Pourquoi : le 07/12, six fonctions de base étaient cassées sans qu'aucun test ne le voie (boucle des boîtes mail,
carte « Créer … » pas en direct, rapport de tâche absent, Goutte sans fin, connexion Google Android, compte supprimé
puis recréé). Alex : « Il faudrait des tests de régression supplémentaires sur d'autres éléments critiques. »

Légende : **bout en bout** = le geste de la personne, joué dans l'app, jusqu'à ce qu'elle voit (faux pont ou faux
guichet) ; **en partie** = un écran, une règle ou le pont seul ; **non** = rien d'automatique. « P » = colonne Pont des
parcours (`docs/release-journeys.md`). Tout ce qui est listé tourne dans la batterie de sortie
(`scripts/release-battery.sh` : toutes les classes `BipAgentsUITests`, tout `testDebugUnitTest`, la boîte noire).

| Parcours | iPhone | Android | Tests |
|---|---|---|---|
| Connexion Apple | non | — | à la main (liste plus bas) |
| Connexion Google | — | non | à la main ; correctif `fix-google-signin` (mauvais client) pas fusionné |
| Connexion par code e-mail | bout en bout | bout en bout | `GoutteEndTests`, `DeviceInstantTests` / `GoutteEndTest`, `DeviceInstantTest` (faux guichet) |
| Nouvel appareil | bout en bout | bout en bout | `DeviceInstantTests`, `DeviceApproveLockTests` / `DeviceInstantTest`, `DeviceApproveLockTest` |
| Téléphone perdu | bout en bout | bout en bout | `GoutteEndTests` cas A / `GoutteEndTest` (la Goutte finit, « Je n'ai plus cet appareil ») |
| Code de secours | en partie | en partie | `RecoveryCodeWordsTests` / `RecoveryCodeWordsTest` (le code fait et gardé ; pas la connexion par code) |
| Compte supprimé puis retour | en partie | bout en bout | `GoutteEndTests` cas B / **`AccountDeletedBackTest`** (nouveau : supprimer, vider, revenir, « Garder mon compte ») |
| Code bêta | non | en partie | `BetaOfferWordingTests` / `BetaJoinNoCodeTest`, `BetaOfferWordingTest` (écrans ; pas le guichet réel) |
| Achat (magasins) | non | non | à la main (vrais magasins) |
| Liaison d'une place | bout en bout | bout en bout | parcours J01+ (appairage par le QR du pont) ; claim : P (`test_cloud_setup.py`) |
| Créer un agent à la main | en partie | en partie | `CreateAgentChoicesTests` / `AgentCreateTest` (la feuille, le formulaire) |
| Créer un agent par Bip | non | bout en bout | **`ProposalCardLiveTest`** (nouveau : la carte arrive en fin de tour) ; P : `test_agent_create.py` |
| Créer une équipe | non | en partie | `GuideTeamTest` (lecture de la carte) ; P : `test_guide_team.py` |
| Cartes accord / question | bout en bout | bout en bout | J11, J12 (P, i, A) ; J13 (P, i) |
| Carte de proposition (plan, offre) | bout en bout | bout en bout | J67, J68, J71 |
| Ajouter une boîte mail | connu-rouge | connu-rouge | `MailboxesLoopTests` / `MailboxesLoopTest` (branche `fix-mailbox-loop`) ; J60 : P seulement |
| Agenda, Drive, Outlook, Obsidian | en partie | en partie | `GoogleCalendarScreensTests`, `DrivesScreensTests`… / `GoogleCalendarTest`, `DrivesTest`… (écrans, faux pont) |
| Connecteur (carte) | en partie | en partie | J15 (P) ; `CreatedToolsTests` / `CreatedToolsUiTest` |
| Tâche de fond et son résultat | en partie | bout en bout | J39, J46 (P, i, A) ; **`TaskResultShownTest`** (nouveau) ; P : `test_long_work.py` (+ branche `fix-task-report-shown`) |
| Pages et fichiers | bout en bout | bout en bout | J02–J08, J56, J73 |
| Voix, réponse vocale | en partie | en partie | `QuickTalkTests`, `DictationStartTests` / `voice/*` ; J05 bulle : à la main |
| Routines | en partie | en partie | J41 ; `RoutineWayTests`, `AutonomousDeleteTests` / `RoutineTriggersTest`… ; P : `test_routines.py` |
| Partage famille | en partie | en partie | J32, J33 (P, i, A) ; J34–J38 : P seulement |
| Crédit et forfait | en partie | en partie | `WeeklyCreditTests`, `CreditUsedTests` / `CreditUsedUiTest`, `CreditShareTest` |
| Sauvegarde et restauration | en partie | en partie | `SettingsRestoreTests` / `SettingsRestoreTest` (réglages) ; places : `release-battery/upgrade.py` |
| « Isoler » | en partie | en partie | `IsolerOneSwitchTests`, `IsolateAskTests` / `IsolerOneSwitchTest`, `IsolateAskTest` |
| Notifications | bout en bout | bout en bout | J24 (`RealBridgeTimelineTests` / `NotificationOpenTest`), voie `routes` |
| Réglages : chaque entrée ouvre son écran | bout en bout | bout en bout | **`MenuEntriesOpenTests`** / **`MenuEntriesOpenTest`** (nouveaux) |
| Applis et outils : chaque entrée, sans boucle | bout en bout (Mails connu-rouge) | bout en bout (connu-rouge, voir plus bas) | **`MenuEntriesOpenTests`** / **`MenuEntriesOpenTest`** (nouveaux) |

## Les nouveaux tests (07/12, branche `regression-journeys`)

| Test | Appli | Temps mesuré | Ce qu'il vérifie |
|---|---|---|---|
| `MenuEntriesOpenTests` (2 tests) | iPhone | 262 s (Réglages 94 s, Applis et outils 169 s) | Chaque `settings.*` et chaque `tool-*` ouvre un écran ; retour à la liste ; après « Réglages de X › Connecter / Ajouter ou gérer », la liste est à 2 retours au plus |
| `MenuEntriesOpenTest` (3 tests) | Android | 29 s | Pareil ; et le « Connecter » de la fenêtre d'un agent ne retombe jamais sur ⊞+ en haut |
| `ProposalCardLiveTest` | Android | 1 s | La carte « Créer Sport » arrive à la fin du tour, sans rouvrir (rouge si l'app ne relit plus `/v1/guide`) |
| `TaskResultShownTest` (2 tests) | Android | 3 s | Le résultat d'une tâche de fond (tour du pont, ou message seul) s'affiche une fois, sans rouvrir |
| `AccountDeletedBackTest` | Android | 1 s | Supprimer le compte, vider le téléphone, se reconnecter : « en cours de suppression », « Compte », « Garder mon compte » |

Ils entrent seuls dans la batterie (toutes les classes iOS, tout `testDebugUnitTest`) : ≈ 4 min 30 de plus côté iPhone
(réparties sur 4 simulateurs), ≈ 35 s côté Android (mesuré sur aibox, 07/12).

### Connus-rouges (marqués, le test échoue le jour où ils sont corrigés)
- **Mails**, les deux applis : « Ajouter ou gérer les boîtes mail » repousse la page Mails (iPhone) ; « Connecter »
  ouvre ⊞+ en haut (Android). Correctif : branche `fix-mailbox-loop`. Marqué `knownRed` (iPhone, `XCTExpectFailure`
  strict) et `KNOWN_RED` (Android).
- **Agenda, Contacts, Santé, Android** (trouvé par `MenuEntriesOpenTest`) : dans la fenêtre d'un agent, « Connecter »
  ouvre ⊞+ en haut, pas la page de l'outil. Même défaut que Mails. **Pas de branche de correctif.**

## À la main avant chaque sortie (≈ 35 min)

Ce qu'aucun test automatique ne peut faire : les vrais services d'Apple et de Google, les vrais magasins.

| Vérification | Où | Temps |
|---|---|---|
| Connexion Apple sur un iPhone neuf (ou app supprimée), jusqu'à l'accueil | TestFlight | 3 min |
| Connexion Google sur un Android (build Play interne), jusqu'à l'accueil ; message d'erreur clair si refus | Play test interne | 3 min |
| Connexion Google sur l'iPhone | TestFlight | 2 min |
| Code e-mail reçu en vrai (boîte réelle, pas le faux guichet), délai < 1 min | les deux | 3 min |
| Achat d'un forfait en bac à sable (Apple) et en test de licence (Play), le crédit affiché ensuite | les deux | 8 min |
| Code bêta réel au guichet de production (un code de test), « Créer mes agents » jusqu'aux agents | une appli | 5 min |
| Ajouter une vraie boîte mail (IMAP de test) depuis la fenêtre d'un agent, sans boucle | les deux | 4 min |
| Une notification réelle (APNs / FCM) touchée : la bonne conversation | les deux | 3 min |
| Une note vocale enregistrée et réécoutée (micro réel) | une appli | 2 min |
| Suppression de compte puis « Garder mon compte » sur un compte de test | une appli | 2 min |
