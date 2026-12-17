## Ragon 0.9.10.1

**Ragon 0.9.10.1 ajoute deux nœuds : un PC Windows 11 avec AMD Ryzen AI Max, et un Mac Apple silicon (M5 Max, M5 Pro).** Tous deux servent le même modèle que les autres nœuds, et les clients de votre réseau les trouvent d'eux-mêmes. Les moteurs sont ceux de 0.9.10, inchangés.

### Ce que vous obtenez

- **Nœud Windows :** `install.ps1 -Role node` installe le nœud comme service Windows qui démarre avec le PC, même si personne n'a ouvert de session. Les clients le trouvent sur un réseau privé, s'appairent avec lui, y exécutent des jobs et lui confient des tâches Night Shift ; un nœud DGX Spark peut y copier son modèle (`sync-model`, repris par hachage après une interruption). Le service arrête le moteur quand le PC manque de mémoire et le redémarre quand la mémoire revient.
- **Nœud Mac Apple silicon :** `install.sh --role node` sur macOS 27.2 ou ultérieur installe le nœud comme service système qui démarre avec le Mac, même si personne n'a ouvert de session, et sert le modèle à votre réseau local sur le port 8000.
- **Appairage et Night Shift depuis chaque client :** les clients Linux, macOS et Windows s'appairent avec un nœud et lui confient des tâches Night Shift avec `ragon` seul, sans `ragon-admin`.

### Avant et après la mise à jour

1. **Mise à jour :** mettez à jour un client ou un nœud Windows avec `ragon update`, ou relancez l'installateur de la version (`install.sh`, `install.ps1`).
2. **Nœud Mac :** mettez-le à jour en relançant `install.sh --role node` ; sur le Mac, `ragon update` ne met à jour que votre propre client.
3. **Nœud Windows après une coupure de courant :** certains PC restent éteints au retour du courant. Activez « restore on AC power loss » (restauration après coupure secteur, ou le même réglage sous un autre nom) dans le firmware du PC, ou appuyez une fois sur le bouton d'alimentation ; le service du nœud démarre alors tout seul, sans que personne ne soit connecté.

### Sécurité

- **Corrigé : un client du réseau pouvait passer le contrôle du premier compte.** La passerelle du modèle et le service des comptes lisaient les en-têtes des requêtes différemment, si bien qu'une requête venue du réseau pouvait passer pour locale. 0.9.10 a ce défaut : mettez à jour chaque nœud et chaque client.

### Problèmes connus

- **Nœud Windows sans recherche web, voix, recherche d'images ni forge :** le nœud sert le modèle, les jobs et Night Shift ; ces quatre fonctions arrivent avec 0.9.11. La recherche web propre à un client continue de fonctionner.
- **Nœud Windows, à vérifier avec 0.9.11 :** l'audit réseau (`ragon-admin audit egress`), l'entrée d'images et la sortie structurée, ainsi que ses chiffres de mémoire au-delà du repos. Un long tour Work y a pris 191 s ; une limite de temps réglée pour le nœud arrive avec 0.9.11.
- **Nœud Mac : service du modèle uniquement.** Il n'exécute aucun job, n'accepte ni appairage, ni copie de modèle, ni tâches Night Shift, et n'a pas encore de messageries du téléphone, de recherche web, de voix, de recherche d'images, de forge ni d'audit réseau ; elles arrivent avec 0.9.11, avec ses chiffres de mémoire. Utilisez-le uniquement sur un réseau de confiance : comme le moteur Mac de 0.9.10, il ne vérifie ni connexion ni clé d'API sur le port 8000.
- **Mémoire au repos sous Windows (W2)** : inchangée depuis 0.9.10 ; un moteur au repos avec un contexte de 32K occupe 1,1–1,5 GiB de plus que la cible.
