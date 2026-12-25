<p align="center"><a href="README.md">English</a> · Français</p>

<p align="center"><picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/bipagents-fr-dark.png">
    <img src="docs/github/bipagents-fr-light.png" width="100%" alt="BipAgents — Une table pour deux ?">
</picture></p>

<p align="center"><strong>Tes agents IA sur iPhone, iPad et Android.</strong><br>Ils tournent sur ton ordinateur ou dans ton espace privé en Europe.</p>

<p align="center"><a href="https://bipagents.com/fr/demo/">Voir la démo</a> · <a href="#démarrer">Démarrer</a> · <a href="https://bipagents.com/fr/">bipagents.com</a></p>

## Ce que tes Bips savent faire

« Trouve-moi une table pour deux vendredi. » Ton Bip vérifie les disponibilités et te laisse choisir l’heure avant de réserver.

<p align="center">
  <img src="site/src/bipagents/shots/home-fr.jpg" width="31%" alt="Tes Bips et tes discussions de groupe">
  <img src="site/src/bipagents/demo/book_table-fr.jpg" width="31%" alt="Le choix du restaurant et de l’heure">
  <img src="site/src/bipagents/demo/sleep_week-fr.jpg" width="31%" alt="Une semaine de sommeil en un graphique">
</p>

- Appelle tes Bips en **Live**, les mains libres. Chacun a sa voix.
- Lis et corrige ce que tes Bips retiennent dans ton **Carnet**.
- Confie le tri de tes mails et ton agenda à un Bip.
- Suis ton Bip dans son navigateur et reprends la main à tout moment.
- Prépare ton voyage sur une page avec une carte interactive.
- Écoute deux Bips présenter un podcast sur le sujet de ton choix.
- Programme des routines et reçois une alerte à la fin des tâches longues.
- Partage un Bip en famille tout en gardant ton espace privé.

## Comment ça marche

**BipAgents 1.3 fait tourner tes agents avec son propre moteur en Rust.** Il appelle le modèle de ton choix et vérifie les autorisations.

### Tu pars de zéro

BipAgents s’installe sans Hermes. Tes conversations, ta mémoire et tes fichiers vivent sur la machine qui fait tourner tes Bips.

```mermaid
flowchart TB
    App["App mobile"] <--> Engine["BipAgents · Rust"]
    Engine <--> Data["Mémoire et discussions"]
    Engine <--> Model["Modèle d’IA"]
```

### Tu utilises déjà Hermes Agent ?

Lance la commande sur cette machine et choisis tes agents, dont le principal si tu veux. Les deux moteurs partagent leur mémoire et leurs conversations. Commence une discussion dans Hermes et poursuis-la sur ton téléphone.

```mermaid
flowchart TB
    App["App mobile"] <--> Rust["BipAgents · Rust"]
    CLI["Terminal"] <--> Hermes["Hermes Agent"]
    Rust <--> Profiles["Profils choisis<br/>Mémoire et discussions"]
    Hermes <--> Profiles
```

Ton Hermes continue de tourner avec ses réglages, ses clés et ses outils externes. Ses routines ne sont pas copiées.
Si tu avais relié **BipAgents 1.2** à ton Hermes, la mise à jour conserve ce fonctionnement jusqu’à ce que tu lances [`bipagents switch-rust --keep-hermes`](installer/README.fr.md#si-tu-as-déjà-hermes).

## Vie privée et sécurité

- **Tes Bips demandent ton accord** avant une action sensible, comme payer ou supprimer un mail.
- Le coffre saisit tes mots de passe et numéros de carte sans les montrer aux Bips.
- Le modèle voit les messages auxquels il répond et leur contexte, jamais les secrets du coffre.
- Avec l’isolation activée, chaque Bip a son propre bac à sable.

Le coffre et le navigateur en direct exigent que tous les profils soient isolés. À côté d’Hermes, BipAgents bloque les commandes et le code sans bac à sable. Hermes garde ses propres règles.

<p align="center"><picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/security/who-sees-what.fr.dark.svg">
    <img src="docs/security/who-sees-what.fr.light.svg" width="480" alt="Qui voit quoi ? Le modèle voit les messages, les sites voient les visites et le relais transmet les notifications scellées. Le service de clés garde une part de clé pour chaque place protégée.">
</picture></p>

Un agent peut se tromper et la personne qui gère le serveur pourrait accéder aux données de la machine. [Sécurité](docs/security-model.fr.md) · [Données de l’app](docs/app-data.fr.md) · [Signaler une faille](SECURITY.md)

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

Choisis ton modèle puis scanne le QR code dans [l’app](https://bipagents.com/fr/beta/). [Guide d’installation](docs/self-hosting.fr.md) · [Mises à jour et sauvegardes](installer/README.fr.md)

**Chez Kerfy Studio** · [Demande un code pour la bêta gratuite](https://bipagents.com/fr/code/) et profite d’un espace privé dans l’UE.
Les places sont limitées. Les formules payantes ouvriront après la bêta.

- Chaque semaine, **Solo** inclut 1,20 € de **crédit IA**, **Plus** 3,60 €, **Duo** 2,40 € et **Famille** 4,80 € (jusqu'à 6 personnes).
  En Duo et en Famille, le crédit est partagé. L'app estime le nombre de messages que ça représente.
  Une tâche dans le navigateur consomme plus qu'un simple message.
- Le crédit se renouvelle le lundi à 4 h, à l'heure de l'espace de la personne qui paie.
  Le reste du crédit de la semaine expire à ce moment-là. Tu gardes tes recharges achetées.

## Explorer le projet

[Moteur](bridge-rs/src/agent_runtime/) · [Serveur BipAgents](bridge/README.fr.md) · [Fonctions](docs/what-the-bridge-adds.fr.md) · [Contribuer](CONTRIBUTING.md) · [Licence MIT](LICENSE) · [Marques](TRADEMARKS.fr.md)

[Kerfy Studio](https://kerfystudio.com/) édite BipAgents. Le code complet des apps et du service d’abonnement reste privé.
Merci à Nous Research pour [Hermes Agent](https://github.com/NousResearch/hermes-agent), le projet libre dont nous utilisons le format de profils. Nous maintenons des [correctifs](hermes/patches/README.md) pour les anciennes installations qui utilisent Hermes. Les voix des Bips utilisent Pocket TTS de [Kyutai](https://kyutai.org).

Vérifie nos engagements dans le code publié du chiffrement des comptes ([iOS](App/Features/Account/AccountCrypto.swift) · [Android](android/app/src/main/java/io/github/bipagents/account/AccountCrypto.kt)) et les [scénarios de démo](App/Resources/Demo/demo.json).

[Joue avec les Bips](https://bipagents.com/play/?lang=fr) · [@Bob_AI_Digger](https://x.com/Bob_AI_Digger) · <support@bipagents.com> · <security@bipagents.com>
