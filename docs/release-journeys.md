# Parcours de sortie — ce que la personne doit VOIR

Règle d'Alex (6/11) : « Il faudra éviter à tout prix des régressions de ce type-là quand on fait des releases, des
grosses releases. Très important. »

Ce qui l'a déclenchée : depuis le 3/11 (commit 40794026, l'envoi passe par le pont), chaque photo envoyée s'affiche
« 0 Ko » et ne s'affiche jamais. Les tests du pont vérifiaient seulement ce que le modèle reçoit ; les tests UI de
l'iPhone tournaient en démo, qui ne passe jamais par ce chemin. Personne ne regardait l'écran.

Donc, à chaque sortie : les gestes d'une personne, joués par les VRAIES apps contre un VRAI pont (la version de
sortie), avec un faux Hermes dont le « modèle » répond comme un agent (il écrit mot à mot, appelle des outils, rend des
fichiers, des pages, des cartes, pose des questions, demande des autorisations). Chaque parcours vérifie ce qui est À
L'ÉCRAN : la vignette a une image et une taille, le fichier s'ouvre, la carte montre ce qu'elle demande.

**Une seule commande** : `scripts/release-journeys.sh` (≈ 20 min). Elle imprime le tableau ci-dessous rempli
(✅ / ❌). **Une sortie ne part pas si un parcours échoue.**

## Les trois couches

| Colonne | Quoi | Où |
|---|---|---|
| **Pont** | Le parcours fait comme les apps le font en HTTP, et CHAQUE page de la conversation vérifiée « affichable » : chaque photo a sa taille et ses octets, chaque fichier se télécharge, chaque carte a ses champs, chaque ligne « En attente » a quelque chose à montrer, et chaque champ a le type que les deux apps savent lire (un seul champ faux et l'iPhone perd la page entière). | `bridge/tests_blackbox/test_journeys.py` + `bbkit/displayable.py` (dans la suite boîte noire complète aussi) |
| **iPhone** | L'app réelle (pas la démo), appairée par le QR code de l'installation au pont, sur un simulateur temporaire ; regarde l'écran. | `BipAgentsUITests/ReleaseJourneysTests.swift` (+ `App/Features/Conversation/JourneyProbe.swift`, DEBUG) |
| **Android** | L'app réelle (MainActivity, ChatScreen) sous Robolectric, contre le pont en vrai HTTP ; regarde l'écran (nœuds Compose). | `android/app/src/test/java/io/github/bipagents/journeys/ReleaseJourneysTest.kt` |

Les parcours avec d'autres personnes et les nouveautés (J32 et après) ont leurs propres fichiers, à côté : pont
`test_journeys_people.py` et `test_journeys_features.py` (+ `bbkit/people.py` : un guichet pour « Partager en
lecture », le téléphone d'un ami, deux foyers reliés ; `bbkit/displayable_people.py` : ce que leurs écrans doivent
pouvoir dessiner), apps `ReleaseJourneysPeopleTests.swift` et `journeys/ReleaseJourneysPeopleTest.kt`, servis par
`serve_journeys_people.py` (le pont des parcours, un guichet, le projet d'Alex partagé avec sa carte).

Le pont et son faux Hermes : `bridge/tests_blackbox/bbkit/journeys.py` (un pont « comme chez quelqu'un » : agent Vie,
outils isolés dans le bac à sable, ses fichiers servis, sa porte HTTPS) et `bbkit/model.py` (le « modèle »). Les
photos y sont gardées comme Hermes v0.22.5 les garde (un fichier du profil nommé dans le message, par le chemin
qu'Hermes voit dans son conteneur), pas comme le pont l'imagine. `serve_journeys.py` sert ce pont aux apps.

Mots-clés que le faux modèle comprend : `#fichier`, `#page`, `#memoire` (une page qui se souvient), `#riche` (réponse riche V4), `#carte`, `#trajet` (la carte collée dans une page), `#outil`, `#question`, `#approbation`,
`#secret`, `#coffre` (J64), `#connexion` (J65), `#connecteur`, `#lent`, `#jours` (au premier tour d'une conversation : un historique sur trois
jours, réponses avec leur `reasoning`), `#reel` (le rythme de GLM par Hermes : 1,5 s d'attente puis 1 à 3 mots toutes
les 60–200 ms) (voir `bbkit/model.py`) ; et pour J32 et après (`PeopleModel`) :
`#routine`, `#tache`, `#famille`, `#etapes`, `#relais` ; pour les agents proactifs (J67–J72, `bbkit/proactive_journeys.py`) : `#plan`, `#offre`, `#ia-muette`.

## Les parcours

Légende : **P** = colonne Pont, **i** = iPhone, **A** = Android ; « existant : … » = déjà couvert par un test qui
tourne à chaque sortie (pas contre ce pont-ci) ; **manuel** = à faire à la main sur TestFlight / Play interne avant
la bêta.

### Envoyer

| N° | Parcours | Ce que la personne doit voir | Automatisé |
|---|---|---|---|
| J01 | Envoyer un texte | Son message tout de suite ; la réponse arrive d'un coup, une fois écrite (jamais mot à mot) | P, i, A |
| J02 | Envoyer une photo | La vignette avec l'IMAGE, jamais « 0 Ko » ; elle s'ouvre en plein écran ; toujours là en rouvrant (relue depuis le pont) | P, i, A |
| J03 | Envoyer plusieurs photos | Chacune avec son image, dans l'ordre, avant et après réouverture | P, i, A |
| J04 | Envoyer un document | Son nom et sa vraie taille ; il s'ouvre ; la conversation reste lisible ensuite | P, i, A |
| J05 | Envoyer une note vocale | La bulle vocale (durée, ses mots) ; elle se réécoute | P (ses mots) ; bulle et audio : manuel |
| J06 | Photo + texte | Les deux, dans la même bulle | P, i, A |
| J53 | Photo + note vocale | Le micro reste à côté d'« Envoyer » quand une photo est choisie ; la photo reste pendant l'enregistrement ; ses mots et la photo partent en UN message | P (`test_threads_send.py`), i, A (`ComposerVoiceWithFilesTest`) |

### Recevoir

| N° | Parcours | Ce que la personne doit voir | Automatisé |
|---|---|---|---|
| J07 | Une réponse avec un fichier | La ligne du fichier ; il s'ouvre | P, i, A |
| J08 | Une réponse avec une page | La page dans la conversation (un aperçu compact depuis le 27/11), puis en plein écran au toucher, avec son contenu | P, i, A |
| J09 | Une réponse avec une carte | La carte, une seule fois (seule, ou dans la page du trajet qui la tient : jamais une deuxième fois à la fin, 7/11) | P, i, A |
| J10 | Les étapes de l'agent (outils) | Ses étapes entre ses mots, dans l'ordre | P |

### Cartes

| N° | Parcours | Ce que la personne doit voir | Automatisé |
|---|---|---|---|
| J11 | Une question de l'agent | La carte avec la question et ses choix ; un toucher, l'agent continue avec la réponse | P, i, A |
| J12 | Une autorisation (commande) | Ce qu'elle demande ; « Oui, vas-y » ; l'agent continue ; la réponse reste dans la conversation | P, i, A |
| J13 | Une carte « mot de passe » (secret) | Dans la conversation pendant que l'agent attend ; elle s'en va une fois remplie, même ailleurs | P, i |
| J14 | (retirée le 09/12 : plus aucune carte de site) | — | — |
| J15 | Une carte « connecteur » | La carte ; répondue, l'agent continue | P |
| J16 | Une carte répondue depuis la Boîte | Elle quitte la conversation ; la ligne de la Boîte est lue | P |
| J17 | Une carte après « Arrêter » | Plus de carte en attente ; la conversation continue | P |
| J21 | Une carte répondue tard (après la fin du tour) | L'agent reprend avec la réponse | existant : `test_cards_resume.py` |
| J22 | Une carte « e-mails » (déplacer, archiver) | Une seule carte par décision, dans la conversation et la Boîte | existant : `test_mail_cards.py`, `test_cards_inline.py` |

### Envoyé ou pas, en attente

| N° | Parcours | Ce que la personne doit voir | Automatisé |
|---|---|---|---|
| J18 | « Pas envoyé » puis renvoyer | « Pas envoyé · Toucher pour réessayer » sous un message qu'aucun tour n'a pris (envoyé pendant un tour qui a déjà agi, `#note`, puis « Arrêter » avant son étape suivante ; pendant un tour qui n'a encore rien fait, le message le relance et il est pris : pas de « Pas envoyé », turn_restart.rs) ; un toucher le renvoie, la réponse vient, le message une seule fois | P, i, A |
| J74 | « Pas envoyé » resté, puis un nouveau message | Un message « Pas envoyé » laissé tel quel (le tour arrêté après des mots ajoutés, comme J18), puis un nouveau message : le nouveau message et sa réponse s'affichent, le message du tour arrêté reste, « Pas envoyé » reste sous le sien ; pareil une fois la conversation relue (iPhone : rouverte ; Android : revenue au premier plan). Les ponts depuis le 5/11 nomment ce message lui-même dans `replaced` de la relecture `after=` qui le suit ; les apps cherchent l'élément que la page rejoint avant d'ôter ce que `replaced` nomme, donc tiennent avec tous les ponts (06/12 : l'iPhone ne montrait plus que « Messages précédents » et ce message, apps 1.1 et 1.2). Pont : `replaced` ne nomme plus un élément de sa propre page, branche `fix-unsent-tail-bridge` (après 1.2, avec son test boîte noire J74) | i, A |
| J75 | Ajouter une boîte mail depuis les applis | La fenêtre Mails de Vie : « Connecter » (ou « Ajouter ou gérer les boîtes mail ») ouvre la page Mails, jamais « Applis et outils » à nouveau (la boucle du 07/12) ; « Ajouter une boîte mail » : Proton, l'adresse, le mot de passe, le port du faux IMAP, « Connecter » : le pont se connecte, la boîte est sur la page Mails, Vie la lit (le pont la liste parmi les siennes, `mail_search` répond) ; un mauvais mot de passe : refusé (P) ; limitée à Vie, son chevron puis « Ajouter ou gérer » ramène à LA page Mails, jamais une deuxième | P (`test_journeys_proactive.py`), i, A |
| J19 | « En attente » montre chaque sorte de message | Une photo, un document, un texte « Après » envoyés pendant une réponse : chacun dans « En attente » avec ce qu'il est (jamais une ligne vide) | P ; apps : retiré en 1.2 (plus de file ni d'« Après » à l'écran) |

### Boîte, notifications, le reste

| N° | Parcours | Ce que la personne doit voir | Automatisé |
|---|---|---|---|
| J20 | Le rapport d'une routine | Dans la Boîte et la conversation, avec son fichier ; la pastille compte | P |
| J23 | La pastille de la Boîte | Le bon nombre, remis à zéro une fois lu | existant : `test_boite_badge.py` |
| J24 | Une notification ouvre le bon endroit | La conversation, sur le bon message, les plus récents dessous | existant : `test_notifications_journal.py`, iOS `RealBridgeTimelineTests`, Android `NotificationOpenTest` |
| J25 | Les salons (plusieurs agents) | Les messages de chacun, qui répond, les fichiers | existant : `test_rooms*.py` ; apps : manuel |
| J26 | Partager avec un ami (lecture) | Le lien s'ouvre chez l'ami ; « Vu par N personnes » ; la carte partagée | parcours J32, J33 ; existant : `test_read_shares.py`, `test_read_share_live_count.py` |
| J27 | Une tâche de fond (1.2 : invisible) | L'agent dit ce qu'il lance et répond pendant qu'elle tourne ; rien d'elle à l'écran (ni ligne, ni pastille, ni budget) ; son résultat arrive comme un message de l'agent, avec la notification ; à sa limite d'argent, une ligne de l'agent (ce qu'il a trouvé) | existant : `test_jobs.py`, `test_long_work.py`, `test_subtasks_hidden.py` ; apps : manuel |
| J28 | Les routines | Créer, « Mode silencieux », glisser → 🗑 « Supprimer ? » | existant : `test_routines.py` ; iOS démo `AutonomousDelete/SwipeTests` ; réel : manuel |
| J29 | La copie hors ligne | La conversation s'ouvre sans réseau, telle qu'elle était | Android `OfflineCopyTest` (unitaire) ; iPhone : manuel |
| J30 | Changer d'agent | La conversation du bon agent, son nom, sa couleur | manuel |
| J31 | Le guide | Le guide répond et propose ses premiers pas | existant : `test_guide.py`, `test_guide_team.py` ; apps : manuel |

### Avec d'autres personnes (amis, foyers)

| N° | Parcours | Ce que la personne doit voir | Automatisé |
|---|---|---|---|
| J32 | Un ami ouvre le projet partagé | Son lien : « Alex te montre un projet », « Voir », puis la conversation (les mots d'Alex, les réponses de l'agent), en lecture seule, ouverte avec la clé de SON téléphone ; chez Alex, « Visible par 1 personne » | P, i, A |
| J33 | L'ami voit la carte du projet | La réponse avec sa carte : la carte native (ses lieux, « Ouvrir l'itinéraire »), pas une page à ouvrir | P, i, A |
| J34 | Relier deux foyers | Réglages › Famille : « Ton foyer », l'autre parmi « Proches reliés » ; dans « Qui peut écrire à qui », ses agents (« Coach (Marie) ») | P ; apps : manuel |
| J35 | Un agent partagé avec un proche | Chez Marie : « Alex partage Cuisine avec toi », « Ajouter », SA conversation (ses mots, la réponse) ; chez Alex : « avec Marie · N messages », jamais ses mots | P ; apps : manuel |
| J36 | Prévenir la famille | La carte « Prévenir Marie ? » (les mots, à qui) ; rien ne part avant « Envoyer » (la règle unique du 10/12 le garde) ; chez Marie : « Alex · … Transmis par Vie », sa Boîte | P ; apps : manuel |
| J37 | Trouver une date avec un autre foyer | Chez Marie (Boîte) : « Dîner » d'Alex et les soirs libres pour les deux, jamais leurs rendez-vous ; d'accord : réservé dans les deux agendas | P ; apps : manuel |
| J38 | Les agents de deux foyers s'écrivent | Chez Marie : « Vie (Alex) ⇄ Coach · 2 messages · Voir l'échange », l'échange en lecture ; rien dans SA conversation avec Coach | P ; apps : manuel |
| J51 | La famille avec un ordinateur à la maison éteint | Réglages › Famille s'ouvre sur ce qui répond (« Ton foyer », « Proches reliés ») ; une ligne simple : « Ton ordinateur à la maison ne répond pas pour l'instant… » ; jamais « … ont eu un souci » en rouge. Une maison (tailnet) et une place : la maison scanne l'invitation de la place, la place la joint par le relais | P (`test_family_relay.py`), i, A |
| J58 | Relier deux maisons, ou une place à une maison, par le relais de Kerfy Studio | Deux installations à la maison sur deux réseaux : l'invitation scannée dans un sens ou dans l'autre relie les foyers (plus de « c'est son app qui scanne ») ; leurs agents, nouvelles et partages passent ; le relais coupé : « … ne répondent pas pour l'instant », puis tout revient ; au moment du lien : « Le relais de Kerfy Studio ne répond pas pour l'instant » | P (`test_journeys_people.py`, et `test_family_relay_anywhere.py` : deux maisons, relais coupé, relais qui triche), i, A (l’invitation d’une maison scannée depuis le pont des parcours) |

### Nouveautés de cette sortie

| N° | Parcours | Ce que la personne doit voir | Automatisé |
|---|---|---|---|
| J39 | L'agent lance sa tâche lui-même (1.2) | Une tâche de fond lancée sans carte ni notification à elle ; rien dans « Routines et veilleurs » (ni « En ce moment », ni « Validé pour toi ») | P, i, A |
| J40 | La règle unique (10/12) : le critique reste demandé | La carte d'une commande qui supprime (ce qu'elle fait), « Oui, vas-y », l'agent continue ; rien validé à sa place | P |
| J41 | Une routine créée dans la conversation, sans carte | La routine en marche tout de suite, dite à chaque fois ; aucune carte dans la conversation (règle du 10/12) ; une ligne dans « Ce que tes agents font tout seuls » | P, i, A |
| J41b | Une routine créée pendant le passage d'une routine | Éteinte, une carte « … a créé la routine « Veille du matin » : … La démarrer ? » ; « Oui » la lance (règle du 10/12) | P |
| J42 | Les « Étapes » | Pendant le travail, les étapes viennent de ce que fait l'agent ; dès qu'il écrit sa liste, c'est la sienne : ses lignes et leur état (fait, en cours). iPhone et Android (1.2, « Détail du travail » retiré, toujours éteint ; Android aligné le 1/12, Alex) : repliées sous la ligne de travail, un toucher les montre ; rien sous la réponse une fois finie | P, i, A |
| J43 | La limite d'échanges entre agents | Au 5e message entre deux agents : UNE carte « Continuer l'échange ? » dans la conversation ; « Oui, vas-y » : la carte part, l'agent continue | P ; apps : manuel |
| J46 | Le stop de la conversation arrête la tâche (1.2) | Une tâche lancée par l'agent ; le bouton stop de la conversation : l'agent et sa tâche s'arrêtent, rien ne revient pour elle | P, i, A |
| J44 | Quick Talk suit la réponse | Le message suivi jusqu'à sa réponse (`GET /v1/threads/{t}/sends/{client_id}`) : en cours, puis les mots à dire ; une carte : passé à l'écran | P (le pont seulement) |
| J45 | L'écran pendant le tour | Dans une conversation de plusieurs jours (`#jours`), une réponse au rythme d'un vrai modèle (`#reel`), l'écran regardé PENDANT le tour : jamais une date (« Hier », « Jeudi 5 novembre ») sans rien dessous, jamais une date sous son message ; la réponse grandit (jamais un seul mot plus d'1 s) ; ses mots ne disparaissent jamais, même quand elle devient le message gardé | P, i, A — ⚠️ attendu tant que `turn-layout` n'est pas fusionné (`known=` dans `scripts/release-journeys.sh`) |
| J47 | Le Carnet sous la réponse | Sous la réponse de Vie : « A consulté 1 page · Noté dans Léa » (pas d'« Étapes » pour le Carnet) et UNE question du jour ; un toucher sur « 36 » écrit « Pointure : 36 » au nom de la personne, sans relancer l'agent ; « Annuler » ne retire que cette réponse ; « Oublie ça » depuis l'app (aperçu puis confirmation) efface le fait, la conversation garde ce qui a été dit | P, i, A |
| J48 | « Oublie ça » depuis l'app | Sur la page d'une personne, un appui long sur un fait › « Oublier » : où il est (l'aperçu du pont), puis « Oublier » : le fait quitte la page et le pont | i ; Android : dans J47 (depuis la page de Léa) |
| J52 | Déplacer un point du Carnet | Sur la page « Famille », les points en une ligne (libellé en gras, mascotte de l'agent à droite) ; un appui long sur « BipAgents · panorama concurrentiel… » (noté par Vie) › « Déplacer vers… » › « BipAgents » (proposé) › une section › « Déplacer » : le point quitte Famille, « Déplacé vers « BipAgents ». » ; « Annuler » le remet ; refait, Vie réécrit un point semblable sur Famille (`#rangement`) : il va dans BipAgents | P, i, A |
| J50 | Chercher dans le Carnet sans réseau | La copie du Carnet venue du vrai pont (à l'ouverture du Carnet) répond quand le réseau est vraiment coupé (comme en mode avion : toutes les voies, le tailnet ET la porte du réseau local ; iPhone `-journeyNetworkCut`, Android `NetworkCut`) : la réponse et « Hors connexion · à jour du … » ; avant, le tailnet seul coupé, Android reste en ligne par la porte locale, sans « Hors connexion » ; la copie part avec le dernier agent de ce serveur | i, A |
| J54 | L'agent de la famille dans la conversation habituelle | Sur l'accueil, « Maison · Pour toute la famille · de Marie » (l'agent de la famille du lieu de Marie) ; un toucher : l'écran de conversation des agents de la personne (mêmes bulles, même zone d'écriture, son « + »), sans Live ni Bureau ; son message envoyé, la réponse vient ; sur le pont, sa conversation avec lui a ce message ; l'en-tête (« de Marie ») ouvre SA page (« Historique »), pas les réglages d'un agent | i, A ; le pont : `test_shared_agents.py` (`main`) |
| J55 | Un fichier à l'agent de la famille | Dans « Maison » (l'agent de la famille du lieu de Marie), une photo choisie : sous elle, une fois, « Ce fichier sera chez Marie, visible de toute la famille » ; envoyée avec ses mots, la réponse la nomme (« 1 photo ») ; sur le pont, elle est dans sa conversation (gardée chez Marie, servie par son propre pont) ; sa page › « Fichiers » : sa photo et le PDF de Paul, « de Paul » ; demandé (`#fichiers`), l'agent cite le fichier de Paul dans SON tour ; plus tard, une autre photo : la phrase ne revient pas | i, A ; le pont : `test_shared_agent_files.py` (lus dans le tour de chacun, le propriétaire compris, jamais d'un autre foyer ; Word, Excel, texte d'un scan reconnu sur le téléphone ; supprimé par qui l'a envoyé, à la fin du partage, « Ne plus l'utiliser ») |
| J56 | Une page qui se souvient | Une réponse avec une page de courses (`#memoire`) ; avec son champ, elle vit dans la conversation (04/12 : un toucher ne l'ouvre plus en plein écran), « Pain » tapé dedans puis « Ajouter » : la ligne s'affiche là ; fermée puis rouverte (ou l'app relancée), « Pain » est toujours là, gardé par le pont (une seule fois, même renvoyé) ; la page n'atteint rien d'autre que sa porte (`bipstore:`) | P, i, A (Android : la porte de l'app contre le vrai pont, la page sans JavaScript sous Robolectric) |
| J57 | La ligne d'un ami dans la page partagée | Dans le projet partagé, une page qui se souvient (`#memoire`) ; l'ami l'ouvre, tape « Pain » puis « Ajouter » : la ligne s'affiche chez lui (« En attente » s'il le faut), arrive chez Alex à son nom (le canal scellé des votes), revient listée dans sa copie ; Alex supprime la page : elle disparaît du téléphone de l'ami, avec ses données | P, i, A (Android : la porte « ami » de l'app contre le vrai guichet des parcours, la page sans JavaScript sous Robolectric) |
| J59 | « Puis-je utiliser Rappels ? » | « Rappelle-moi… » (`#demande-outil`) : UNE carte dans la conversation, « Vie demande un outil · À vérifier », Rappels (son nom et sa ligne, jamais les mots de l'agent), la raison de l'agent en une ligne, « Aussi pour » ; « Oui » (la permission du système simulée) : la ligne « ✓ Rappels activé pour Vie · Modifier », l'agent continue dans le même tour ; la carte n'est plus sur l'autre appareil | P, i, A |
| J60 | Mails : « Oui, connecter » | La carte Mails dit « Oui, connecter » (aucune boîte) ; l'écran « Ajouter une boîte mail » s'ouvre par-dessus la conversation, Vie déjà cochée ; « Ajouter » : retour dans la conversation, « ✓ Mails activé pour Vie », l'agent répond ; fermé sans rien connecter : la carte attend toujours | P ; apps : manuel (la boîte d'essai du pont n'est pas joignable depuis l'écran « Ajouter une boîte mail ») |
| J61 | « Non » | (Calendrier : J59 a déjà allumé Rappels) « ✕ Refusé · Calendrier · Modifier » ; l'agent continue sans ; redemandé dans la même conversation : aucune deuxième carte | P, i, A |
| J62 | La météo, toujours là (1.2) | « Il pleut demain ? » : aucune carte, la météo est déjà dans les outils de Vie (le socle) ; l'agent répond avec | P, i |
| J63 | Sans personne, et une app d'avant | Une routine qui « demanderait » un outil : aucune carte, aucune notification, son rapport le dit en une phrase ; une carte lue comme une app d'avant : la carte générique (« Vie demande l'outil Rappels », « Oui, vas-y / Non »), « Oui, vas-y » sur Rappels qu'aucun téléphone ne partage : « Active « Rappels » dans Applis et outils, ou mets l'app à jour. », la carte reste | P |
| J64 | La ligne du coffre (le coffre rassure) | « Connecte-toi au fournisseur » (`#coffre`) : sous la réponse, avant la ligne du Carnet, UNE ligne « Rempli par le coffre sur fournisseur.example, sans le donner à l'agent » ; un toucher ouvre le coffre (Face ID) sur l'identifiant « Fournisseur » ; la marque cachée nulle part | P (`test_journeys_vault.py`) ; i, A ; Android : la ligne dessinée, pas touchée (le verrou du téléphone ne se passe pas sous Robolectric) |
| J66 | « Mets à jour l'app » | L'app tenue pour la build 3 sous le plancher du pont des parcours (`[app_floor]` 5) : le plancher lu dans le statut du vrai pont (son `X-Bip-App` est parti), la bande « Cette version ne peut plus écrire à Vie. » à la place de la barre ; la conversation se lit ; sur une carte, « Oui, vas-y » refusé sur le téléphone (« Rien n'est parti ») et « Non » arrive à l'agent ; Stop arrête un tour ; l'accueil : la carte en tête, le support s'ouvre (iPhone) ; mise à jour (build 10) : on écrit de nouveau | P (`test_journeys_features.py`), i, A |
| J65 | « Je le taperai moi-même » | « Connecte-toi au fournisseur » (`#connexion` ; le pont des parcours a le navigateur de Vie, un faux Chrome, et son écran, un faux VNC : `journey_bridge(browser=True)`, aussi pour les apps via `serve_journeys.py`) : la carte « Enregistrer · Refuser » et la ligne « Je le taperai moi-même » ; un toucher : le Bureau s'ouvre main prise ; le quitter : l'agent dit « tu es connecté » dans le même tour ; la carte répondue « ✋ Tapé par toi dans le Bureau » ; rien dans le coffre | P (`test_journeys_vault.py`) ; i (le Bureau sur l'écran factice du pont, `bbkit/fake_screen.py`), A ; Android : la réponse `self` et la main données par le pont, comme l'app après le verrou (absent sous Robolectric) |
| J67 | « Initiative » toujours « Intelligente » (1.2) | Plus de réglage sur la page de Vie ; « je pars à Lisbonne… » (`#plan`) donne la carte du plan, « Non merci » la replie en « Plan non retenu · Lisbonne » ; une app 1.0 lit « smart » | P (`test_journeys_proactive.py`), i, A |
| J68 | Un plan et une offre | « Je pars à Lisbonne… » (`#plan`) : UNE carte « Vie propose un plan · Lisbonne », ses 3 moments (l'heure de Lisbonne), « Je peux aussi : » et deux pastilles ; une pastille « Oui » : son travail arrive dans la conversation, elle devient « ✓ … » ; « Ta chambre est prête » décoché, « Prévoir » : « ✓ Plan prévu · Lisbonne · 2 moments · Voir », deux routines « une seule fois » sur le pont ; rien avant « Prévoir » ; une app 1.0 voit le plan et ses offres en cartes génériques | P, i, A |
| J69 | « Réparer / Arrêter » | Un veilleur en panne (« Lancer maintenant » trois fois) : sa carte dans la Boîte, sans appel au modèle ; « Réparer » : un tour de Vie, le veilleur reste allumé ; l'autre : « Arrêter », éteint, sur sa page ; sans réponse 4 jours, la carte revient, poussée : « Sans réponse, il s'arrête le {date}. », jamais arrêté avant (P) ; le modèle de Vie muet (`#ia-muette`, 1.3.2) : chaque routine lancée à la main le dit une fois dans la conversation, sous son nom, « Ton modèle ne répond pas. » ; elle reste prévue, aucune carte | P, i, A |
| J70 | Les réponses dues | La boîte ajoutée : UNE carte d'accord « Je te dis quand un e-mail attend ta réponse… », « Oui » ; le soir (tout de suite ici), « Vie · 2 e-mails attendent ta réponse », une ligne par e-mail (expéditeur, objet, « depuis … »), ni la réponse déjà faite ni l'envoi en masse ; « Oui » : un tour qui ne lit que ces e-mails et écrit les brouillons, rien n'est envoyé ; depuis 1.2, plus d'interrupteur « Réponses dues » à l'écran (la page des boîtes de l'agent ne le montre pas) : la veille s'arrête par le pont | P, i, A |
| J71 | Une offre de l'« Intelligente » | Vie toujours en « Intelligente » (1.2 : plus de réglage) ; une passe sur trois messages de la journée (`POST /v1/proactive/passes`, le petit modèle factice) pose UNE carte « Vie propose · Cadeau Léa », sa question, « Avec : une page » et la ligne ambre « Il te demandera ton accord avant de payer. » ; « Oui » : son travail démarre ; Vie avec « Santé » : aucune passe ne lit ses conversations (règle stricte, P) | P, i, A (le pont des parcours de l'app : celui des personnes a déjà les 2 cartes non demandées du jour de Vie, J70) |
| J72 | « Garder ? » des réponses dues | La veille de la boîte allumée (sa fin par défaut à 2 jours sur le pont des parcours, 90 chez soi) : UNE carte « Le veilleur « Réponses dues · camille@proton.me » tourne depuis {durée}. Le garder ? Sans réponse, il continue. » (sa vraie durée depuis le « Oui » : « 3 mois », « 6 mois » après un « Garder »), « Garder » / « L'arrêter le {date} », jamais deux ; « Garder » : 90 jours de plus, la veille reste allumée, la ligne répondue « Garder · … » ; sans réponse à sa date : toujours allumée, la carte une fois de plus, poussée, sa date 14 jours plus tard ; encore sans réponse : « jusqu'à ce que tu l'arrêtes » ; « L'arrêter le {date} » (le « Non » d'une app 1.0) : arrêtée à sa date, une ligne dans la Boîte, jamais redemandée (P) | P, i, A |
| J73 | Réponse riche V4 et « Modifier » une page | Contre le vrai pont, une réponse riche (`#riche`) : bulle d'intro (`reply.intro`), bande de chiffres clés et tableau 4 colonnes en cartes avec « Moins cher » (`reply.flush`, `reply.figures`, `reply.tableCards`, `reply.cheapest`), encadré de fin (`reply.closing`) ; puis une page (`#page`) dont l'aperçu compact (`page.preview`) s'ouvre en plein écran, et « Modifier » (`page.change`) : le plein écran se ferme, la demande est dans le fil sans la note `page-change`, le pont l'a, et l'agent a reçu la note (le faux modèle répond « Page <id> : je fais la modification demandée. ») | P, i, A |

**Ce que les parcours J32 et après ont trouvé (6/11)**

- **Le banc servait parfois le pont d'un autre arbre** (`scripts/release-journeys.sh`, corrigé ici) : toutes les
  exécutions partagent `~/release-journeys/target`, donc le binaire `target/release/bipbridge`, et chaque test du pont
  démarre un pont depuis ce chemin. (1) `rsync -a` garde les dates des fichiers du Mac, souvent plus anciennes que la
  dernière construction (d'un autre arbre) ; seul `src/main.rs` était touché, et cargo gardait la bibliothèque de
  l'autre arbre (vu : un pont construit pour cette branche sans `/v1/approval-level` ni `/v1/approvals/auto`, pourtant
  dans ses sources). (2) Une exécution lancée pendant une autre reconstruit ce binaire sous les tests de la première
  (le 6/11 vers 16 h : quatre exécutions à la fois, sur des arbres différents). Désormais chaque exécution touche toutes
  ses sources, construit sous un verrou et sert SA copie (`<run>/bipbridge`). Les tableaux des exécutions qui en
  chevauchaient une autre sont à refaire.
- Petit, pas affiché (**corrigé**, branche `people-fixes`) : la vue « Partager avec… » d'Alex
  (`GET /v1/agents/{a}/shares`) donnait le `title` de chaque conversation de Marie, c'est-à-dire ses premiers mots,
  alors qu'`agent_shares.rs` promet « qui, quand, combien de messages ». Elle ne le donne plus (J35 le vérifie) ; aucune
  des deux apps ne l'affichait (« avec Marie · N messages »), Android ne le lit plus.
- Vérifié contre le vrai Hermes v0.22.5 (bf0203a794, `gateway/platforms/api_server.py` `_handle_list_sessions`, les
  correctifs de `hermes/patches/` n'y touchent pas) : `GET /api/sessions` répond `{"object": "list", "data": [...]}`,
  ce que `peers.rs` (`bot_chat`) lisait ; seul le faux Hermes répond `sessions`. `bot_chat` lit maintenant les deux,
  comme `hermes.rs` (**corrigé**, `people-fixes`) : J38 passe par la liste du faux Hermes (`sessions`),
  `test_households_and_peers.py` par `data`.
- `displayable.py` ne connaît pas encore les cartes « Étapes » (`kind: steps`) : il les déclare « no app draws » ;
  `displayable_people.check_page` les vérifie comme les deux apps les dessinent (à reporter dans `displayable.py`).
- **Android : « Visible par N personnes » ne s'affichait jamais** (J32, Android, **corrigé** dans `people-fixes` :
  `session` nullable dans `OwnerShares.View`, tests avec les vraies réponses du pont) : le pont donne la vue du
  partage d'un projet avec `"session": null` (`GET /v1/read-shares?agent=`, de même la réponse de
  `POST /v1/read-shares`) ; Android la lit avec `session: String = ""` non nullable (`readshares/OwnerShares.kt` `View`,
  `net/Json.kt` sans `coerceInputValues`) : `JsonDecodingException: Expected string value for a non-null key 'session',
  got null literal instead at path: $.session`. Chez Alex, le projet que voit Léa dit « Inviter des amis » au lieu de
  « Visible par 1 personne ». La même lecture (`OwnerShares.keep`) suivait la création du partage par « Inviter des
  amis » (le partage fait au pont, l'app en erreur), et chaque changement (invitation annulée, invité retiré, fin) :
  corrigée de même (`OwnerShares.decodeView`). `ProjectAgentTest` passait parce que son exemple n'avait pas de
  `session` ; l'iPhone la lit en optionnel (`ReadShareView`, testé avec les mêmes réponses).
- Sous Robolectric, « Voir » ne navigue pas (la coroutine du bouton reprend hors du fil principal après son appel au
  guichet : « Method setCurrentState must be called on the main thread » ; pas sur un téléphone) : J32/J33 Android
  ouvrent alors la conversation comme sa notification l'ouvre ; « Voir » lui-même est vérifié sur l'iPhone.

**Encore à la main (J32 et après)** : les foyers dans les apps (J34–J38 : il faut deux installations servies, l'app
appairée à celle de Marie, reliée à celle d'Alex : `serve_journeys_people.py` n'en sert qu'une) ; la limite d'échanges dans
les apps (J43 : sa carte est dessinée par le code de toutes les cartes, déjà dans J11/J12) ; « Visible par N personnes » sur l'iPhone (le projet n'est pas dans le QR code
des parcours ; Android le vérifie) ; Quick Talk dans les apps (sa voix : manuel).


## Ce que la suite a trouvé (6/11)

- **Photos « 0 Ko », jamais affichées** (J02, J03, J06) : en échec sur main-next 4665c820, sur les trois couches —
  l'iPhone montre une puce « A0 · Zéro ko » à la place de l'image, Android rien ; côté pont la photo n'a pas de taille
  et son adresse répond 404 (Hermes v0.22.5 garde la photo dans un fichier de SON conteneur, que le pont ne lit pas).
  **Passent** une fois `queue-row-empty` fusionné (main-next 31258042).
- **Un document envoyé casse la conversation** (J04, pas corrigé) : une fois le message rangé par Hermes, le pont
  donne la taille du document en mots (`"size": "3 Ko"`, `threads/timeline.rs` `visible()`), les deux apps attendent
  un nombre : l'iPhone et Android rejettent la page ENTIÈRE (« Ça n’a pas marché », plus rien de neuf n'arrive dans
  cette conversation). En plus, sur Android, un document relu depuis le pont ne s'ouvre pas (pas d'`url`).
- **« Pas envoyé »** (J18, apps) : le pont fait juste ; l'iPhone garde « Pas envoyé » sous un message renvoyé avec
  succès et répondu ; Android ne montre jamais « Pas envoyé » dans une conversation ouverte (le pont ne prévient pas
  quand les 10 s passent, et la relecture `after=` ne relit pas l'élément). **Corrigé** par `not-sent-fix` : le pont
  redonne les messages pas encore rangés dans chaque relecture `after=` et prévient (`thread`, `lost`) quand les 10 s
  passent ; l'iPhone ne reporte plus « Pas envoyé » d'une relecture à l'autre.
- **« En attente »** (J19) : une photo ou un document seuls donnaient une ligne vide ; Android envoyait une photo
  pendant une réponse sans la photo. Corrigé par `queue-row-empty`.
- Petit : les messages « Pas envoyé » d'une conversation supprimée reviennent dans la nouvelle (le pont les garde
  3 jours dans `thread_sends`, sans lien avec la conversation effacée). **Corrigé** par `not-sent-fix`.
- À regarder (Android) : vider la conversation principale depuis le pont (`DELETE`), puis la rouvrir pendant une
  réponse, montre une conversation vide. Les parcours Android ont chacun leur propre conversation (pas de `DELETE`).

## J45 sur main-next (9/11, avant `turn-layout`)

- iPhone : une date sous le message envoyé (« Samedi 7 novembre », 8 relevés sur 27, dès 7,4 s, juste avant la fin du
  tour) dans 1 exécution sur 5 : elle ne vient que si une page est relue pendant le tour (un signal du pont, la fin du
  tour), d'où deux tours par exécution. Une ligne dessinée deux fois (même id) n'est qu'une fois dans l'arbre
  d'accessibilité : ce qui est sous le message est aussi LU sur une capture (Vision).
- Android : passe (≈ 940 relevés, « samedi 7 novembre », « Hier », « Aujourd'hui » vus à leur place).
- Pont : passe (aucun élément d'un autre jour après le message pendant le tour).

## Ce qu'il manque encore (prochaines étapes)

- Faire passer l'iPhone et Android sur J08–J10, J13–J17 et J20 (déjà vérifiés côté pont).
- Les parcours « existant » contre CE pont depuis les apps : salons, partages, tâches de fond, routines, notification
  ouverte depuis une vraie poussée.
- Un vrai Hermes derrière le pont (le serveur de build en a un : `~/qc`), une fois par grosse sortie, pour vérifier
  que le faux modèle garde les choses comme lui.

## Conditions réelles (05/12)

Pourquoi : le 05/12 au matin, le Tailscale de l'iPhone d'Alex était coupé depuis la nuit. Les conversations passaient
par la porte du réseau local, mais les groupes de l'accueil et le Carnet restaient sur l'adresse tailnet : plus de
sections, plus de « Déplacer vers… », le Carnet « Hors connexion ». Aucun parcours ne coupait jamais le tailnet, et
aucun ne faisait tourner les NOUVELLES applis face à un pont PLUS ANCIEN (ce que vivent les installations à la maison :
les stores mettent les applis à jour avant que la personne mette à jour son serveur). Alex, 05/12 : « Ok pour tes
points » (point 2 : batterie en conditions réelles).

La commande `scripts/release-battery.sh release` inclut ces trois voies après les parcours et les tests UI.

| Voie (suite) | Commande seule | Ce qu'elle fait |
|---|---|---|
| Tailnet coupé (`routes`) | `scripts/release-routes.py --modes down,blackhole` | Les vraies applis appairées (tailnet allumé, comme à la maison) à un pont qui a son adresse tailnet ET sa porte ; puis, dès le lancement : le tailnet refusé (`down` : Tailscale éteint, le nom introuvable) ou un trou noir (`blackhole` : aucune réponse, jusqu'au délai de connexion de l'appli) ; la porte répond |
| Pont lent (`slow`) | `scripts/release-routes.py --modes slow:3,slow:10` | Le même pont, chaque réponse retardée de 3 s puis de 10 s, sur les deux chemins : quels écrans passent « hors ligne » ou restent vides alors que le pont vit |
| Applis du jour face au pont d'avant (`previous`) | `scripts/release-compat.py --previous-bridge [--control <dossier des parcours>]` | Les applis du candidat et leurs parcours (son harnais) face au pont de `previous_public` (`scripts/release-battery/budgets.json`) : les scénarios de la colonne Pont, joués par les applis |

Les contrôles des deux premières voies (iPhone `BipAgentsUITests/ReleaseJourneysRoutesTests.swift`, Android
`journeys/ReleaseJourneysRoutesTest.kt`), ce que la personne voit :

1. l'accueil : Vie dans la section de son groupe (« Perso »), et « Déplacer vers… » sur un appui long ;
2. le Carnet en ligne : son sommaire venu du pont, jamais « Hors connexion » ;
3. un message envoyé dans la conversation de Vie, et sa réponse ;
4. une page dans une réponse, ouverte en plein écran avec son contenu ;
5. les notifications : une réponse arrivée appli fermée met « Nouveau message » sur la ligne de Vie (iPhone ; Android :
   le point de l'accueil), et ouvrir la conversation la lit sur le pont.

Le banc (`bridge/tests_blackbox/serve_journeys_routes.py`, `bbkit/route_proxy.py`) : le pont des parcours avec ses
deux chemins, chacun derrière un mandataire que les tests pilotent par un port de contrôle
(`GET /route?tailnet=up|down|blackhole|hang&delay=<s>`). Le tailnet est `https://localhost:<port>` pour l'iPhone (il
n'appaire qu'une adresse https ; le mandataire termine le TLS comme `tailscale serve`, avec une autorité de test ajoutée
au trousseau du simulateur) et `http://localhost:<port>` pour Android (accepté en debug) ; la porte est
`https://127.0.0.1:<port>` (le certificat du pont, épinglé). Deux hôtes différents : les applis essaient le tailnet,
puis la porte (pas une place « porte seule »). `blackhole` laisse tomber chaque SYN (une écoute sans place libre,
Linux) ; par le tunnel ssh de l'iPhone, le Mac accepte la connexion puis plus rien ne vient. Le retard ne touche jamais
la poignée de main TLS : 3 s, c'est 3 s par réponse. `up` (témoin : rien de cassé) prouve que les contrôles passent
quand tout répond. `hang` (accepté, jamais répondu) garde ce que l'appli demande encore au tailnet.

Règles : un contrôle n'est jamais relancé (comme un parcours) ; un ❌ bloque (NO-GO). `--expected iphone/home:<pourquoi>`
montre un rouge connu en ⚠️ sans le compter (jamais à une sortie). La voie `previous` compare chaque rouge, sans le
relancer, au même test des mêmes applis face au pont du candidat (le dossier des parcours de la batterie) : un parcours
que la version d'avant avait, inchangé, et qui casse = « écart » = NO-GO, sauf s'il passe rejoué une fois avec le
harnais de la version d'avant (`--server-ref <previous> --apps-ref <candidat>`) = « harnais », à expliquer ; un
parcours redéfini depuis (sa ligne
ci-dessus a changé, « (1.2) ») = « redéfini », à expliquer comme un instable (`budgets.json` `previous_bridge.expected`
une fois décidé) ; un parcours nouveau = « nouveauté » (montré, l'appli doit le dire simplement) ; rouge aussi face au
pont du jour = déjà compté par les parcours.

### Quand c'est NO-GO (relecture du 05/12 : jamais un GO pour une mauvaise raison)

Une voie dit NO-GO dès qu'une de ces lignes est vraie :

- **Un rouge.** Un contrôle ❌ (`routes`, `slow`), un « écart » ❌ (`previous`). Jamais relancé.
- **Pas de témoin, ou « non vérifié ».**
  - `routes` et `slow` : le témoin `up` (tout répond) passe en premier sur chaque appli, ajouté même s'il n'est pas
    demandé (≈ 2 min par appli et par voie, mesuré le 05/12 : iPhone 122 s, Android 108 s en parallèle). S'il n'est pas
    tout vert, le banc est cassé pour cette appli : ses autres modes ne sont pas joués et sont « non vérifié » ❓.
  - `previous` : un rouge sans résultat face au pont du jour est « sans témoin » ❌ ; une appli qui ne donne aucun
    test (pas construite, pas de pont, Mac pas prêt) est « non vérifié » ❌.
- **Une appli ou un mode pas joué.**
  - `routes` et `slow` : chaque (appli, mode) prévu et sans résultat à la fin est « pas joué » ❌. C'est le cas si la
    voie de l'appli s'est arrêtée sur une erreur (notée dans le résumé), si Gradle est coupé au bout d'une heure (tué
    aussi sur le serveur), ou après un arrêt. Un contrôle « sauté » compte aussi : seul un pont absent en fait sauter un.
  - `previous` (et `compat`) : une appli jamais atteinte est « pas jouée » ❌. Un test de l'arbre de l'appli sans
    résultat est « pas joué » ❌ : 8 tests joués sur 43 ne donnent jamais un GO.
- **Un « harnais » 🔁 ou un « redéfini » 🔁 pas encore expliqué.** Ils sont rangés avec les instables
  (`reruns.tsv` `pass`) : NO-GO (instables à expliquer) jusqu'à leur explication.
  - « redéfini » ne vient que d'un changement de sens du parcours : sa colonne « Parcours » ou « Ce que la personne
    doit voir » a changé depuis la version d'avant. La colonne « Automatisé » ne compte pas (J08 n'y a gagné que « A »).
  - Pour lever l'un ou l'autre, regarder d'abord l'erreur et la capture, puis :
    `python3 scripts/release-battery/report.py explain <dossier de la batterie> '<id du test ou un morceau>' test
    '<pourquoi>' --follow-up '<où c'est suivi>'`. Utiliser `bug` au lieu de `test` si c'est un vrai défaut de
    l'appli : cela reste NO-GO jusqu'au correctif.
  - Un écart décidé par Alex s'inscrit dans `budgets.json` `previous_bridge.expected` (parcours, mots de l'erreur,
    pourquoi). Il sort ensuite « voulu » ✅, sans bloquer. Inscrits le 05/12 (13:08) :
    - J67 et J71 : « Alex 05/12 : accepté ; avec un serveur 1.1, Vie reste Basique ; il faut mettre le serveur à
      jour » ;
    - J39 et J46 : « avec un serveur 1.1, la personne voit le comportement 1.1 des tâches de fond ».

Écarts connus du banc par rapport au vrai réseau :

- **iPhone, `down`** : par le tunnel ssh, le Mac accepte la connexion puis la ferme. L'appli voit −1005 (« la
  connexion a été perdue »). Un vrai Tailscale éteint donne plutôt −1003 (« nom introuvable »).
- **iPhone, `blackhole`** : le Mac accepte la connexion puis rien ne vient. L'appli coupe à son délai de lecture, au
  lieu d'un délai de connexion. Sur le serveur (Android), le SYN est vraiment perdu.

Un arrêt de la batterie (Ctrl-C, ou la limite de temps) laisse 30 s aux étapes `routes`, `journeys` et `compat`, comme
aux labos. Leur nettoyage arrête d'abord le tunnel et le simulateur, puis s'occupe du serveur (Gradle, ponts servis,
dossier).

Durées mesurées le 05/12 (Mac mini, aibox ; sans compter l'attente des créneaux iOS, 0 à 22 min ce jour-là) :
tailnet coupé ≈ 17 min (iPhone ≈ 6 min en `down`, ≈ 10 min en `blackhole` où chaque rouge attend 60 s ; Android
≈ 3,5 + 4 min, en parallèle) ; pont lent ≈ 22 min (iPhone 10 + 12 min ; Android 3 + 7 min) ; applis du jour face au
pont d'avant : Android 9 min (pont d'avant en cache), iPhone ≈ 40 min estimées (construction complète de l'arbre du candidat
comprise ; le 05/12, arrêté après 8 tests sur 43 pour laisser les créneaux iOS à l'intégration 1.2). Le témoin `up` : 10/10 en 5 min.
Il passe désormais en tête de `routes` et de `slow` : ≈ 2 min de plus par voie (iPhone 122 s ; Android 108 s, en
parallèle), ≈ 4 min pour les deux.

Premiers résultats (int-1.2.1 `7cbe04e3f`, 05/12) — le brief
`BipAgents-reprise/passation-pro/briefs/battery-real-conditions.md` les détaille :

- **Tailnet coupé** : l'iPhone est rouge sur l'accueil (ni section « Perso » ni « Déplacer vers… ») et sur le Carnet
  (« Ton ordinateur semble éteint ou hors ligne. », « Tes agents tardent à répondre. ») dans les deux modes : le défaut
  du 05/12. Rouges aussi, sur les deux applis : les notifications (« Nouveau message » jamais vu : les compteurs lus
  au lancement par le tailnet, avant que la porte soit trouvée, jamais relus) ; en trou noir, la conversation (le
  message « Pas envoyé », « Hors ligne : les derniers messages gardés sur ce téléphone. ») et donc la page. Android :
  le Carnet suit la route du moment où il est construit (`NotebookStore.all`, gardé tant que les agents sont les
  mêmes) : construit avant que la porte soit trouvée, « Hors connexion » pour de bon.
- **Pont lent** : Android affiche « Hors connexion · à jour du 5 déc. » sur le Carnet alors que le pont répond
  lentement (3 s : dès 6 s, puis le sommaire du pont à 14 s ; 10 s : dès 20 s, puis à 35 s). iPhone, 10 s : les groupes ne viennent jamais
  (`GET /v1/agents` plafonné à 8 s) ; la page : un toucher sur son aperçu ne l'ouvre pas (3 s et 10 s).
- **Applis du jour face au pont d'avant** (`4089a6903`) : Android 35/40, aucun écart confirmé. J47 (la ligne du Carnet
  sous la réponse) est rouge avec le harnais du candidat, mais vert avec celui de `4089a6903` : c'est le harnais. J39
  et J46 sont redéfinis en 1.2 : la personne voit le comportement 1.1 des tâches, et le test 1.2 attend celui de la 1.2.
  J67 et J71 sont réels : Vie reste « Basique » sur le pont 1.1, et l'appli 1.2 n'a plus le réglage. L'iPhone, arrêté
  après 8 tests, montre les mêmes J47, J39 et J46.

## Carte de couverture (07/12)

Quels parcours critiques sont couverts de bout en bout, en partie ou pas du tout, sur l'iPhone et Android ; les tests
ajoutés le 07/12 et leur temps ; les connus-rouges ; ce qui reste à faire à la main avant chaque sortie (≈ 35 min) :
[release-coverage.md](release-coverage.md).

## Lancer

```sh
scripts/release-journeys.sh                 # tout : pont + iPhone + Android (≈ 20 min)
scripts/release-journeys.sh --no-ios        # sans le simulateur
scripts/release-journeys.sh --expected J02,J03,J06   # rapport : ces échecs connus marqués ⚠️ (jamais pour une sortie)
scripts/release-journeys.sh --expected J64/apps:raison   # seulement les colonnes iPhone et Android (aussi J64/iPhone, J64/Pont, J64/iPhone+Pont) : un rouge du pont compte
JOURNEYS_IOS_PEOPLE_TESTS=testJ32AFriendOpensTheSharedProjectAndSeesItsMessages scripts/release-journeys.sh   # quelques-uns
JOURNEYS_IOS_TESTS=ReleaseJourneysTurnTests JOURNEYS_ANDROID_TESTS='*ReleaseJourneysTest.j45*' scripts/release-journeys.sh   # J45 seul
```

J45 contre un autre pont (un vrai modèle, ses mots imprévisibles) : `TEST_RUNNER_JOURNEYS_TURN='{"pairing": {…QR…},
"message": "…"}'` et `-only-testing:BipAgentsUITests/ReleaseJourneysTurnTests` ; seules les quatre vérifications de
l'écran tournent (sans `#jours` : la conversation de l'agent telle qu'elle est).

Le pont est construit et servi sur le serveur de build (`JOURNEYS_REMOTE`, par défaut celui de
`~/.config/bipagents-dev/build-server.json`), dans son propre dossier effacé après ; Android y tourne aussi ; le Mac ne
fait que l'iPhone (un simulateur temporaire, effacé après, sous les créneaux iOS du Mac). Résultats et journaux :
`.build/release-journeys/<date>/`. Dans la batterie, rien n'est fait deux fois : le pont release qu'elle vient de
compiler est servi tel quel (`JOURNEYS_BRIDGE`), la colonne Pont est lue dans le junit de sa boîte noire complète
(`JOURNEYS_PONT_JUNIT`), et Android part dès la fin de la partie serveur ; seul l'iPhone attend la fin des tests UI
(`JOURNEYS_IOS_AFTER`).

Les paiements par carte d'un veilleur (paiement urgent, « Prêt à acheter ») ne sont pas dans ces parcours (faux pont,
pas de vrai modèle) : la batterie les passe avec `--lab`, sur un vrai labo avec cartes et le vrai modèle
(`scripts/release-battery/cards_lab.py`, `internal/notes/release-process.md` §1 ; ses six vérifications et son coût
dans le rapport de la batterie). Seul : `BIPAGENTS_LAB_DIR=/tmp/bb-cards BIPAGENTS_LAB_TAG=bipagents-cards-<nom>
python3 scripts/release-battery/cards_lab.py --sha <commit> --out <dossier>` (les deux variables sont obligatoires :
`lab.py down --yes` supprime tous les serveurs de ce label).

Le simulateur joint le pont par un tunnel ssh sur le `127.0.0.1` du Mac : lancé depuis Claude Code, le script doit
tourner HORS du bac à sable de Claude (le simulateur n'atteint pas un port ouvert dans le bac à sable : la requête
reste suspendue). Les apps de test ne sont pas signées : sous `-journeyBridge`, la clé du pont est gardée en mémoire
(pas de Trousseau, `App/Model/Keychain.swift`, DEBUG seulement) ; le compte et les clés des partages aussi
(`OfferVault`, `App/Features/Cloud/Guichet.swift`). L'ami joint le guichet des parcours par `-guichetURL` (un tunnel de
plus).

Avant de supprimer un chemin de code, vérifie les [règles de contribution](../CONTRIBUTING.md).
