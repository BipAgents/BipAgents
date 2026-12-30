# BipAgents 1.3.2 • Répondre et réagir

## iPhone et Android

Ajouter `reply_react=1` à chaque GET de timeline, y compris les pages anciennes et les salons. Le pont répond en tête de page avec `"reply_react":1` (entier). Même format sur les éléments de `/changes` quand cette route de labo existe. Ne jamais supposer que cette route existe. Conserver la capacité par fil et par pont. Exemple partiel de GET /v1/threads/t_a/timeline?agent=vie&reply_react=1

```json
{"reply_react":1,"version":19,"thread":{"id":"t_a","agent":"vie"},"items":[
 {"kind":"message","id":"m_a","role":"person","text":"On sera quatre.","reactions":[{"author":"agent:vie","name":"Vie","emoji":"❤️"},{"author":"person","name":"Moi","emoji":"👍"}]},
 {"kind":"message","id":"m_b","role":"agent","text":"Je prévois quatre places.","reply_to":{"id":"m_a","state":"ok","author":"person","name":"Moi","kind":"text","text":"On sera quatre."}}
]}
```

Tous les champs ajoutés sont facultatifs. Sur chaque élément reçu, absence de reactions vaut [], absence de reply_to enlève la citation. Une ligne, nom et extrait de 90 caractères au plus, sans suivre la citation de la source. Traduire « Moi » localement pour author=person dans son fil. Grouper par emoji, compter les auteurs, montrer les noms au toucher. Aucun avis MessageFeedback envoyé ici. Exemples des autres sources

```json
[
 {"id":"m_c","state":"ok","author":"person","name":"Moi","kind":"photo","text":"Photo"},
 {"id":"m_d","state":"ok","author":"person","name":"Moi","kind":"file","text":"plan.pdf"},
 {"id":"m_e","state":"ok","author":"person","name":"Moi","kind":"voice","text":"Message vocal"},
 {"id":"bip-ask-1","state":"ok","author":"agent:vie","name":"Vie","kind":"card","text":"Carte"},
 {"id":"rm_4","state":"ok","author":"agent:cuisine","name":"Cuisine","kind":"text","text":"Du basilic ?"},
 {"id":"m_f","state":"deleted"},
 {"state":"unavailable"}
]
```

## Envoi et saut

POST /v1/threads/t_a/messages comme avant, avec le seul id opaque de la bulle servie. Même fil, même client_id de 8 à 64 caractères ASCII (lettres, chiffres, _ ou -) pour toute reprise. Salon /v1/threads/room:abc/messages sans agent, texte seul. Exemples de requêtes puis de réponses partielles

```json
{"agent":"vie","client_id":"phone_001","text":"Et demain ?","reply_to":"m_b"}
{"agent":"vie","client_id":"phone_002","attachments":[{"kind":"document","path":"/uploads/plan.pdf"}],"reply_to":"m_c"}
{"client_id":"phone_003","text":"Oui","reply_to":"rm_4"}
{"client_id":"phone_001","thread":"t_a","state":"started","run_id":"run_a"}
{"client_id":"phone_001","thread":"t_a","state":"known"}
{"client_id":"phone_003","thread":"room:abc","state":"queued","item":{"id":"rm_5","client_id":"phone_003"}}
```

Une seule bulle locale avec son extrait. Réconcilier par client_id, y compris steered ou queued. Exemple de passage au stockage

```json
{"id":"s_phone_001","client_id":"phone_001","kind":"message","text":"Et demain ?","sending":true}
{"replaced":["s_phone_001"],"items":[{"id":"m_z","client_id":"phone_001","text":"Et demain ?","reply_to":{"id":"m_b","state":"ok","author":"agent:vie","name":"Vie","kind":"text","text":"Je prévois quatre places."}}]}
```

Si la cible est locale ou s_…, attendre l'id définitif par client_id avant de transmettre. Garder le brouillon en cas d'échec. Ne jamais deviner par texte ou heure. Cibles après lecture de leur page avec la capacité, kind message ou carnet_card. Exclure les commandes, les approbations et les questions interactives. Le champ turn du salon reste indépendant.

Toucher la citation ouvre GET /v1/threads/t_a/timeline?agent=vie&reply_react=1&around=m_b&before_count=20&after_count=20. Encoder les valeurs. Vérifier la présence de l'id exact, éclairer la bulle, proposer « Revenir ». Exemple partiel `{"anchor":"m_b","items":[{"id":"m_b"}]}`. Si la source manque dans la réponse, si le réseau manque ou pour unavailable, montrer « Message indisponible » et permettre de réessayer. Pour deleted, « Message supprimé ». La copie du téléphone garde extraits et signes, sauf le 👀 d'un agent. Les en effacer dès disparition ou perte d'accès. Aucun saut vers une autre bulle.

## Réaction publique

POST /v1/threads/t_a/reactions ou /v1/threads/room:abc/reactions. Définir l'état voulu. Un seul emoji Unicode, 64 octets au plus. Retoucher le même envoie null. Sérialiser les gestes par cible, relire sur erreur. L'auteur vient du pont. Exemples d'ajout, changement, retrait, salon et réponses

```json
{"agent":"vie","id":"m_b","emoji":"❤️"}
{"agent":"vie","id":"m_b","emoji":"😂"}
{"agent":"vie","id":"m_b","emoji":null}
{"id":"rm_4","emoji":"👍"}
{"id":"m_b","reactions":[{"author":"person","name":"Moi","emoji":"❤️"}],"version":20}
{"id":"m_b","reactions":[{"author":"person","name":"Moi","emoji":"😂"}],"version":21}
{"id":"m_b","reactions":[],"version":22}
```

Un emoji seul du Bip change cette liste sans ajouter de bulle. Un emoji avec texte donne la liste et une seule nouvelle bulle. Un signe ne confirme aucune action. SSE /v1/threads/events, événement thread. Recharger la cible visible par around même si le dernier curseur est inchangé. Pour tout autre changement, à la reconnexion ou après une réponse du Bip, rafraîchir la fenêtre visible, y compris les anciennes pages consultées. Une page after seule ne suffit pas.

```json
{"thread":"t_a","agent":"vie","version":20,"reason":"reaction","id":"m_b"}
{"thread":"room:abc","agent":null,"version":7,"reason":"room"}
```

## Replis et erreurs

- Ancien pont ou capacité absente, par exemple `{"items":[],"version":5}`. Masquer les réactions publiques. Ajouter la citation comme texte ordinaire avant envoi, sans saut, par exemple `{"client_id":"phone_004","text":"↩ Vie · Je prévois quatre places.\nEt demain ?"}`. Les pouces d'avis restent inchangés.
- Ancienne app sans le paramètre de lecture, rappel en texte sur les réponses, par exemple `{"id":"m_b","text":"↩ Moi · On sera quatre.\nJe prévois quatre places."}`. Aucun message vide.
- Partage en lecture seule, par exemple `{"thread":{"read_only":true},"items":[{"id":"m_b","reply_to":{"state":"unavailable"}}]}`. Aucune écriture ni avis, noms et saut seulement dans le périmètre visible.
- Se fier au statut HTTP. 404 cible absente ou hors fil, 409 conflit ou attente, 403 ou 423 écriture interdite, 422 format invalide. Exemples `{"detail":"message unavailable"}`, `{"detail":"invalid emoji"}`. Conserver le brouillon, relire une page avant de réessayer. Ne jamais renvoyer en silence sans citation.

## Les yeux 👀 pendant que le Bip travaille

Ajouter `"reply_react":1` au corps de chaque POST /v1/threads/{id}/messages (un ancien pont l'ignore). Sans lui, l'app garde la phrase d'aujourd'hui. Un message ajouté au tour en cours, ou en attente derrière lui, porte alors le signe du Bip, sans phrase. L'app ne calcule rien, elle dessine `reactions` comme d'habitude, aussi sur un élément `s_…`. Le signe disparaît de la page à la fin du tour, relire la fenêtre visible comme après toute réponse. `queued` vrai sur un élément `s_…` veut dire qu'il attend son tour. Garder sa bulle à l'écran après la réponse `"state":"queued"`.

```json
{"agent":"vie","client_id":"phone_005","text":"Avant midi","reply_react":1}
{"id":"s_phone_005","client_id":"phone_005","text":"Avant midi","sending":true,"added_during_run":true,"queued":true,"reactions":[{"author":"agent:vie","name":"Vie","emoji":"👀"}]}
```

Ne jamais ajouter `reply_react` à l'adresse de GET /v1/threads/{id}/changes, tous les ponts le refusent (422). Ses éléments portent déjà les réactions.
