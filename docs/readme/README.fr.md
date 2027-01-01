<h1 align="center"><img src="../assets/zato.png" alt="" width="50" height="50" align="absmiddle"> ZATO</h1>

<p align="center"><a href="../../README.md">English</a> · <a href="README.ru.md">Русский</a> · <a href="README.de.md">Deutsch</a> · <a href="README.es.md">Español</a> · <strong>Français</strong> · <a href="README.ja.md">日本語</a> · <a href="README.pt-BR.md" title="Português (Brasil)">Português</a> · <a href="README.zh-CN.md">简体中文</a></p>

**ZATO est une passerelle d’IA que vous hébergez chez vous et partagez avec vos amis.** Votre ordinateur fait tourner un modèle de chat et le mini-PC d’un ami lit les réponses à voix haute. Votre bot n’a besoin que d’une adresse d’API compatible avec OpenAI et d’une clé client. Chacun choisit les modèles qu’il partage.

![Console ZATO avec cinq nœuds connectés et les dernières requêtes sur des données de démonstration](../assets/overview-fr.webp)

- **Une adresse unique.** Déplacez un modèle sur un autre serveur ou changez la cible de `chat/default` sans reconfigurer vos applications.
- **Vos règles d’accès.** Créez une clé par application ou passerelle. Définissez les modèles et opérations autorisés, la date d’expiration et le nombre de requêtes simultanées.
- **Les temps de réponse en détail.** La console distingue la latence de la passerelle du temps de réponse total. Elle affiche la charge, les erreurs et la consommation de tokens lorsque celle-ci est disponible. Les statistiques excluent le contenu des requêtes et des réponses.

## Installation

[Téléchargez une version prête à l’emploi](https://github.com/animamechanica/zato/releases/latest) pour Linux ou macOS. Les archives et les paquets Debian incluent le module réseau facultatif. [Guide d’installation](../QUICKSTART.md#downloads)

### Installation depuis [crates.io](https://crates.io/crates/zato)

Sous Linux ou macOS, il vous faut Rust, Cargo, un compilateur C et un serveur de modèles en marche. Lancez les commandes sans privilèges administrateur.

```sh
cargo install zato
zato init state
zato start state
```

1. Ouvrez la [console](http://127.0.0.1:9091) et connectez-vous avec la clé du fichier `state/operator.key`.
2. Dans **Nœuds**, connectez le serveur, sélectionnez un modèle, lancez la vérification et appliquez la configuration.
3. Dans **Clés d'accès**, créez une clé client pour ce modèle. Dans votre application, indiquez la clé, le nom du modèle et l’URL de base `http://127.0.0.1:8080/v1`.

Pour les démarrages suivants, seule la dernière commande est nécessaire. Limitez l’accès au répertoire `state`.

[Premier démarrage](../QUICKSTART.md) · [Mise à jour sans interrompre les requêtes](../QUICKSTART.md#upgrades) · [Démarrer à partir des sources](../TESTING.md#run-from-source)

## Connecter le ZATO d’un ami

Pour utiliser Tailscale ou Headscale, ouvrez **Système → Réseau**. Avec Cargo, [ajoutez le module réseau de la même version](../AGENT_OPS.md#tailnet). ZATO obtient sa propre adresse. Par défaut, seule l’API est accessible. Vous pouvez activer la console à la même adresse HTTPS.

Par défaut, les deux ports acceptent uniquement les connexions locales. Partagez le seul port de données sur un réseau privé et gardez la console en local. La personne qui héberge les modèles crée une clé **Pour un autre ZATO** donnant accès aux modèles convenus. L’autre ajoute un nœud de type ZATO et importe les modèles depuis son catalogue.

Les requêtes sont traitées chez la personne qui héberge le modèle. L’accès direct aux serveurs de modèles se configure séparément. [Guide de la fédération](../AGENT_API.md#peer)

## Pour les agents IA

Commencez par [llms.txt](../../llms.txt) ou choisissez un guide en anglais.

- [Connecter un modèle, créer une clé et tester la route](../AGENT_SETUP.md)
- [Appeler un modèle avec une clé client](../AGENT_API.md#client)
- [Exploiter la passerelle, la mettre à jour ou revenir à la version précédente](../AGENT_OPS.md)

Si votre agent ne peut pas lire le dépôt, téléchargez [llms-full.txt](https://zato.computer/llms-full.txt) et joignez le fichier à la conversation.
