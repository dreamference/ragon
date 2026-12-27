## Ragon 0.9.11.1

**Ragon 0.9.11.1 corrige un défaut qui pouvait supprimer un fichier pendant une modification.** Tout le reste est identique à 0.9.11.

### Corrigé

- **Une modification ne supprime plus le fichier.** Quand le modèle écrivait une modification qui déplaçait un fichier vers son propre chemin, Ragon supprimait le fichier et annonçait quand même une réussite. C'est maintenant une modification normale, et le fichier reste.
- **Une modification s'arrête avant de perdre du texte.** Si une étape d'une modification devait remplacer ou supprimer ce qu'une autre étape a écrit ou utilise encore, Ragon refuse la modification et ne change rien.

### Avant et après la mise à jour

1. **Mettez à jour chaque ordinateur où vous utilisez Ragon :** lancez `ragon update`, ou relancez l'installateur (`install.sh`, `install.ps1`).
2. **Si un fichier a été supprimé dans une session, ouvrez une nouvelle session après la mise à jour.** La mise à jour ne restaure pas les fichiers supprimés.

### Problèmes connus

- Les problèmes connus de 0.9.11 concernent aussi cette version, sauf le fichier supprimé. Voir les [notes de 0.9.11](https://github.com/dreamference/ragon/releases/tag/v0.9.11).
