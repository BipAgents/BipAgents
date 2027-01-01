<p align="center"><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/github/bipagents-fr-dark.png">
  <img src="docs/github/bipagents-fr-light.png" width="420" alt="BipAgents — Une table pour deux ?">
</picture></p>

<p align="center"><strong>Tes assistants IA sur iPhone, iPad et Android.</strong><br>
Tu dînes dehors vendredi ? Demande à un Bip de trouver les tables libres et de réserver celle que tu choisis.<br>
Tes Bips tournent sur ton ordinateur ou dans un espace privé au sein de l’UE.</p>

<p align="center"><a href="#démarrer">Démarrer</a> · <a href="https://bipagents.com/fr/demo/">Voir la démo</a> · <a href="README.md">English</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/table-fr-dark.webp">
    <img src="docs/github/table-fr-light.webp" width="260" alt="Quotidien propose trois restaurants pour vendredi, avec les horaires et les notes.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/home-fr-dark.webp">
    <img src="docs/github/home-fr-light.webp" width="260" alt="Tes Bips, leurs derniers messages et un assistant Cuisine partagé avec toi.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/sleep-fr-dark.webp">
    <img src="docs/github/sleep-fr-light.webp" width="260" alt="Coach compare sept nuits de sommeil sur un graphique et te propose une idée pour ce soir.">
  </picture>
</p>

Demande à un Bip de consulter tes mails et ton agenda chaque matin. Partage un autre Bip avec ta famille pour prévoir les repas. Tu choisis les applis auxquelles chacun a accès. Parle-leur les mains libres ou écris-leur.

## Démarrer

[Rejoins la bêta gratuite](https://bipagents.com/fr/beta/) pour installer l’app et essayer la démo intégrée.

**Chez Kerfy Studio.** Le nombre d’espaces est limité. La [bêta](docs/legal/beta.fr.md) se termine le 5 janvier 2027. Si tu y participes, ton espace reste gratuit jusqu’au 5 février inclus, sans abonnement automatique.

**Chez toi.** Installe [Tailscale](https://tailscale.com/download) sur ton téléphone et ton ordinateur. Laisse l’ordinateur allumé et connecté, sans mise en veille. Sur Mac ou Linux, lance cette commande dans le terminal.

```bash
curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash
```

Sur Windows 11, ouvre PowerShell en administrateur pour installer BipAgents via WSL2.

```powershell
irm https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.ps1 | iex
```

Choisis ton modèle, puis scanne le QR code dans l’app. [Guide d’installation](docs/self-hosting.fr.md) · [Mises à jour et sauvegardes](installer/README.fr.md)

## Vie privée

Tes discussions et tes fichiers sont sur l’ordinateur qui fait tourner tes Bips. La personne qui le gère pourrait y accéder. Le modèle d’IA reçoit tes messages et le contexte nécessaire pour répondre.

BipAgents demande ton accord avant de payer ou de supprimer un mail. Un Bip peut se tromper, alors vérifie les détails avant d’accepter. [Autorisations](docs/security-model.fr.md) · [Données de l’app](docs/app-data.fr.md) · [Signaler une faille](SECURITY.md)

## Prix

**L’installation chez toi est gratuite.** Tu paies les éventuels frais de modèle et d’hébergement.

**Forfaits de Kerfy Studio après la bêta.** Chacun a son espace privé. En Duo (2 personnes) et en Famille (jusqu’à 6), vous partagez le crédit IA.

Les prix sont mensuels, TVA française comprise. Le crédit IA se renouvelle chaque semaine.

| Forfait | Site | App | Crédit IA |
| --- | ---: | ---: | ---: |
| Solo | 11,99 € | 12,99 € | 1,20 € |
| Plus | 22,99 € | 24,99 € | 3,60 € |
| Duo | 17,99 € | 19,99 € | 2,40 € |
| Famille | 26,99 € | 29,99 € | 4,80 € |

Le crédit inutilisé expire le lundi. Tu gardes tes recharges. [Tarifs annuels et conditions](docs/legal/offer.fr.md)

## Comment ça marche

Le [moteur Rust de BipAgents](docs/what-the-bridge-adds.fr.md) appelle le modèle et vérifie les autorisations sans avoir besoin d’Hermes. Avec [Hermes Agent](https://github.com/NousResearch/hermes-agent) de Nous Research, tu peux [partager la mémoire et les discussions des profils de ton choix](installer/README.fr.md#si-tu-as-déjà-hermes) en gardant tes réglages, tes clés, tes outils et tes routines dans Hermes.

[Kerfy Studio](https://kerfystudio.com/) édite BipAgents. Le code complet des apps et du service d’abonnement reste privé. Les voix des Bips utilisent [Pocket TTS](https://kyutai.org/) de Kyutai.

[Code du moteur](bridge-rs/src/agent_runtime/) · [Scénarios de démo](App/Resources/Demo/demo.json) · [Contribuer](CONTRIBUTING.md) · [Licence MIT](LICENSE) · [Marques](TRADEMARKS.fr.md)
