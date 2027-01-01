## Ragon 0.9.12

**Ragon 0.9.12 met à jour l'isolation du navigateur sur les nœuds et les rapports téléphoniques des tâches planifiées.**

### Ce que vous obtenez

- **Quand vous vous déconnectez de la page web, vous restez déconnecté.** Dans la version 0.9.11, un renouvellement de connexion encore en cours pouvait rétablir la session. Les autres limites du renouvellement de connexion de la 0.9.11 sont aussi corrigées : une ancienne copie du jeton de renouvellement d'un navigateur cesse de fonctionner environ 30 secondes après son remplacement, et un renouvellement qui répond pour un autre compte met fin à la session. Une courte panne du service de comptes pendant que la page renouvelle votre connexion ne vous déconnecte pas.

### Avant et après la mise à jour

- **Une machine Linux que vous avez ajoutée avec `ragon-admin node add` ne répond désormais qu'à son nœud principal et à elle-même.** Auparavant, elle répondait encore à tout le monde sur votre réseau. Sa propre page web, l'application de bureau et `ragon` continuent de fonctionner sur la machine elle-même. Si vous l'avez ajoutée avec la 0.9.11 ou une version antérieure, exécutez de nouveau `ragon-admin node add` sur le nœud principal une fois que les deux machines ont cette version.
- **Votre navigateur personnel n'est jamais touché sur un nœud.** Même quand vous travaillez directement sur un nœud avec un écran, les sessions de navigateur sur une machine qui a un fichier `node-id` utilisent désormais toujours le navigateur propre de Ragon au lieu de se rattacher à votre navigateur.
- **Les résultats des tâches planifiées ne sont envoyés à un téléphone associé que si vous l'activez pour la tâche.** Les rapports téléphoniques des automatisations sont désormais désactivés par défaut après la mise à jour ; ajoutez `bridge = true` en haut de `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` affiche l'identifiant) pour chaque tâche qui doit envoyer ses résultats à votre téléphone.

### Problèmes connus

- **L'advisor sur deux DGX Spark lit lentement les longues questions.** Il conserve désormais ses poids en 8 bits : il écrit plus vite, mais lit une question environ 1,8 fois plus lentement qu'en 16 bits, soit 206 s contre 116 s pour 40 000 jetons (deux DGX Spark, médianes de dix questions ; [tous les chiffres](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). La prochaine version corrigera cela. Si vous posez surtout de longues questions, définissez `advisor_8bit_weights = false` sous `[features]` dans la configuration Dreamference des deux machines et exécutez de nouveau `ragon-admin advisor setup` sur les deux.
- **Aucune nouvelle application de bureau pour Windows on Arm.** Cette version ne comprend aucune application de bureau pour les ordinateurs Windows à processeur Arm ; une application que vous avez déjà reste telle quelle, sans modification ni suppression. Le programme de terminal `ragon` est inclus pour ces ordinateurs.
