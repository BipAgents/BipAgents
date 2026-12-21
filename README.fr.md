<p align="center"><a href="README.md">English</a> · Français</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/bipagents-fr-dark.png">
    <img src="docs/github/bipagents-fr-light.png" width="100%" alt="BipAgents — Une table pour deux ?">
  </picture>
</p>

<p align="center">
  <strong>Tes agents IA sur iPhone, iPad et Android.</strong><br>
  Ils tournent sur ton ordinateur ou dans ton espace privé en Europe.
</p>

<p align="center">
  <a href="https://bipagents.com/fr/demo/">Voir la démo</a> ·
  <a href="#démarrer">Démarrer</a> ·
  <a href="https://bipagents.com/fr/">bipagents.com</a>
</p>

## Que peut faire un Bip pour toi ?

« Trouve-moi une table pour deux vendredi. » Ton Bip vérifie les horaires, te montre les choix et te demande ton accord
avant de réserver. Choisis l’heure et il peut ajouter le dîner à ton agenda.

<p align="center">
  <img src="site/src/bipagents/shots/home-fr.jpg" width="31%" alt="Tes Bips et tes discussions de groupe">
  <img src="site/src/bipagents/demo/book_table-fr.jpg" width="31%" alt="Le choix du restaurant et de l’heure">
  <img src="site/src/bipagents/demo/sleep_week-fr.jpg" width="31%" alt="Une semaine de sommeil en un graphique">
</p>

Donne à chaque Bip un rôle et une voix. Confie le tri de tes mails à l’un, le bilan de tes nuits chaque semaine à l’autre.
Écris-leur ou appelle-les les mains libres. Tu peux lire et modifier ce qu’ils gardent dans ton Carnet.

## Comment ça marche

**BipAgents 1.3 fait tourner tes agents avec son propre moteur en Rust.** Il relie l’app à tes agents, appelle le modèle
d’IA de ton choix et vérifie ce que chaque agent a le droit de faire.

### Tu pars de zéro

BipAgents s’installe sans Hermes. Tes conversations, ta mémoire et tes fichiers vivent sur la machine qui fait tourner tes Bips.

```mermaid
flowchart TB
    App["App mobile"] <--> Engine["BipAgents · Rust"]
    Engine <--> Data["Mémoire et discussions"]
    Engine <--> Model["Modèle d’IA"]
```

### Tu utilises déjà Hermes Agent ?

Lance la même commande sur cette machine. Choisis les agents à retrouver dans l’app, y compris ton agent principal si tu veux.
Tu peux commencer une discussion dans Hermes et la poursuivre sur ton téléphone. Les deux moteurs partagent la même mémoire et les mêmes conversations.

```mermaid
flowchart TB
    App["App mobile"] <--> Rust["BipAgents · Rust"]
    CLI["Terminal"] <--> Hermes["Hermes Agent"]
    Rust <--> Profiles["Profils choisis<br/>Mémoire et discussions"]
    Hermes <--> Profiles
```

Ton Hermes continue de tourner avec ses réglages, ses clés et ses outils externes. BipAgents ne copie pas ses routines.
Si tu avais relié **BipAgents 1.2** à ton Hermes, la mise à jour conserve ce fonctionnement jusqu’à ce que tu lances
[`bipagents switch-rust --keep-hermes`](installer/README.fr.md#si-tu-as-déjà-hermes).

## Démarrer

**Chez toi** · BipAgents est gratuit. Les frais éventuels du modèle et de l’hébergement restent à ta charge.
Installe [Tailscale](https://tailscale.com/download) sur ton téléphone et un ordinateur qui reste allumé.
Sur Mac ou Linux, lance cette commande dans le terminal.

```bash
curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash
```

Sur **Windows 11**, ouvre PowerShell en administrateur pour installer BipAgents via WSL2.

```powershell
irm https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.ps1 | iex
```

Choisis ton modèle puis scanne le QR code dans [l’app](https://bipagents.com/fr/beta/).
[Guide d’installation](docs/self-hosting.fr.md) · [Mises à jour et sauvegardes](installer/README.fr.md)

**Chez Kerfy Studio** · [Demande un code pour la bêta gratuite](https://bipagents.com/fr/code/) et profite d’un espace privé dans l’UE.
Les places sont limitées. Les formules payantes ouvriront après la bêta.

- Chaque semaine, **Solo** inclut 1,20 € de **crédit IA**, **Duo** 2,40 € et **Famille** 7,20 € (jusqu'à 6 personnes).
  En Duo et en Famille, le crédit est partagé. L'app estime le nombre de messages que ça représente.
  Une tâche dans le navigateur consomme plus qu'un simple message.
- Le crédit se renouvelle le lundi à 4 h, à l'heure de l'espace de la personne qui paie.
  Le reste du crédit de la semaine expire à ce moment-là. Tu gardes tes recharges achetées.

## Ce que tu contrôles

Tes Bips te demandent ton accord avant de payer ou d’envoyer un mail en ton nom. Le coffre peut saisir tes mots de passe
sans les montrer au modèle. Le coffre et le navigateur en direct exigent que les agents soient isolés.

Le modèle reçoit les messages et le contexte utiles à sa réponse. Un agent peut se tromper et la personne qui gère le serveur
pourrait accéder aux données de la machine. [Sécurité](docs/security-model.fr.md) · [Données de l’app](docs/app-data.fr.md) ·
[Signaler une faille](SECURITY.md)

## Explorer le projet

[Moteur](bridge-rs/src/agent_runtime/) · [Bridge](bridge/README.fr.md) · [Fonctions](docs/what-the-bridge-adds.fr.md) ·
[Contribuer](CONTRIBUTING.md) · [Licence MIT](LICENSE) · [Marques](TRADEMARKS.fr.md)

[Kerfy Studio](https://kerfystudio.com/) édite BipAgents. Le code des apps mobiles et du service d’abonnement reste privé.
Merci à Nous Research pour [Hermes Agent](https://github.com/NousResearch/hermes-agent), le projet libre
dont nous utilisons le format de profils. Nous maintenons des [correctifs](hermes/patches/README.md) pour les anciennes
installations qui utilisent Hermes. Les voix des Bips utilisent Pocket TTS de [Kyutai](https://kyutai.org).
