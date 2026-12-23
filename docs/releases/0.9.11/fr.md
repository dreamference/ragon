## Ragon 0.9.11

**Ragon 0.9.11 vous laisse atteindre Ragon depuis plus de lieux et le partager avec plus de monde :** connexion d'entreprise, deux messageries de plus et Ask dans Admin pour expliquer ce qu'un nœud fait.

### Ce que vous obtenez

- **Ask dans Admin.** Posez une question sur votre nœud dans n'importe quelle langue. Ask explique et donne le lien vers la page où vous faites la modification. Il a été testé en anglais.
- **Connexion d'entreprise.** Les gens peuvent se connecter à l'application de bureau et au terminal avec le propre fournisseur OpenID Connect de votre entreprise. La page web exige toujours un nom d'utilisateur et un mot de passe Ragon. Elle est désactivée tant qu'un administrateur ne l'a pas configurée.
- **Une seule page web pour tous vos nœuds.** La page web est servie par le nœud principal, et un nœud secondaire y envoie votre navigateur. Chaque navigateur se connecte avec un nom d'utilisateur et un mot de passe Ragon.
- **Plus de façons d'atteindre Ragon depuis votre téléphone :** KakaoTalk et WeChat, et des groupes Signal que vous autorisez un par un. Ces services ne sont pas tous privés ; la configuration vous dit ce que chaque fournisseur peut lire.

### Avant et après la mise à jour

1. **Mise à jour :** mettez à jour un client ou un nœud avec `ragon update`, ou relancez l'installateur de la version (`install.sh`, `install.ps1`).
2. **Nœud Mac :** pour passer de 0.9.10.1, relancez `install.sh --role node`.
3. **Page web :** ayez votre nom d'utilisateur et votre mot de passe Ragon prêts. S'il n'y a pas encore de compte, créez-le sur le nœud avec `ragon login`.
4. **Réglages par défaut plus sûrs :** les réglages du bac à sable et des hooks sont renforcés.

### Problèmes connus

- **Utilisez un nœud uniquement sur un réseau domestique où vous faites confiance à chaque appareil.** Sur un nœud Linux ou Mac, l'adresse habituelle de la page web commence par `http://`, si bien que la connexion et le changement de votre mot de passe n'y sont pas chiffrés. Sur un appareil qui fait confiance au certificat du nœud, ouvrez la page avec `https://` à la place. Une correction est prévue pour 0.9.12.
- **Avec plusieurs nœuds, ouvrez vous-même la page du nœud principal.** Quand un nœud secondaire transfère votre navigateur au principal, un autre appareil de votre réseau pourrait répondre à la place du principal et montrer une fausse page de connexion. Mettez l'adresse `https://` propre au principal dans vos favoris et utilisez-la. Une correction est prévue pour 0.9.12.
- **Un serveur de modèle sur une autre machine peut recevoir sa clé sans chiffrement.** Si Ragon l'atteint par `http://`, la recherche d'images et Night Shift envoient la clé en forme lisible. Gardez le serveur de modèle sur le même ordinateur, ou n'utilisez ceci que sur un réseau domestique de confiance. Une correction est prévue pour 0.9.12.
- **L'onglet d'aperçu de l'application de bureau peut générer du trafic réseau avec `/airgapped on`.** Une page web ouverte dans cet onglet peut encore générer du trafic DNS et multicast via WebRTC. Il en est de même avec 0.9.10.1. Gardez l'onglet d'aperçu fermé tant que `/airgapped` est activé. Un correctif est prévu pour 0.9.12.
- **Avec l'air gap activé, désignez votre nœud.** Utilisez `ragon node use <name or address>`. Si aucun nœud n'est désigné, le client en cherche quand même un sur votre réseau local et envoie votre invite à un nœud qu'il trouve. Il ne cherche pas en dehors de votre réseau local. La même recherche existe dans 0.9.10.1.
- **La déconnexion peut ne pas tenir tant qu'un renouvellement de la connexion est encore en route.** Ce renouvellement peut rétablir la session : sur un ordinateur partagé, rechargez donc la page après vous être déconnecté et vérifiez que vous l'êtes bien. Le nœud ne vérifie pas non plus que les deux parties d'une connexion appartiennent au même compte. Ces deux points existaient déjà en 0.9.10.1. Nouveau en 0.9.11 : une copie d'un ancien jeton de renouvellement d'un navigateur peut continuer à fonctionner tant que dure la session de ce navigateur. Une correction est prévue pour 0.9.12.
- **La page web ne s'ouvre pas encore avec la connexion d'entreprise.** Après la connexion d'entreprise, elle demande un nom d'utilisateur et un mot de passe Ragon. Quelqu'un qui n'a qu'un compte d'entreprise peut utiliser l'application de bureau ou le terminal. Une correction est prévue pour 0.9.12.
- **Admin ne s'ouvre pas dans l'application de bureau pour un compte qui utilise la connexion d'entreprise.** Ouvrez plutôt Admin dans la page web, avec le nom d'utilisateur et le mot de passe Ragon définis pour ce compte. Une correction est prévue pour 0.9.12.
- **L'application de bureau n'affiche pas de bouton Admin sur un nœud sans comptes.** Une correction est prévue pour 0.9.12.
- **Signal a besoin d'un nœud avec comptes.** Sur un nœud sans comptes, Signal ne peut pas être configuré ; activez les comptes d'abord. Une correction est prévue pour 0.9.12.
- **Un nœud Mac a besoin d'une puce Apple M5 ou plus récente.** Il ne démarre pas sur M1, M2 ou M4, et M3 n'a pas été mesuré. Les Mac M4 et plus anciens fonctionnent comme clients. Les Mac M4 et M3 reviennent comme nœuds dans la 0.9.12. Le support de M2 est prévu pour 0.9.12.
- **Sur un nœud Mac, un long prompt peut recevoir un premier mot erroné.** Nous l'avons vu sur un prompt d'environ 32 000 tokens, alors que le Neural Engine aidait à lire le prompt ; la fréquence du problème n'est pas encore mesurée. La version 0.9.10.1 a le même moteur. Une correction est prévue pour 0.9.12.
- **Sur un nœud Mac, une réponse courte peut contenir un `</think>` parasite puis se répéter.** Nous l'avons vu dans un test avec une question courte ; la réponse elle-même était juste à chaque fois. Il en est de même avec 0.9.10.1.
- **Les nœuds Windows et Mac font toujours moins qu'un nœud DGX Spark.** Ils n'ont ni recherche web, ni voix, ni recherche d'images ni forge, et n'acceptent pas les images. Un nœud Mac n'accepte non plus ni appairage, ni copie de modèle, ni tâches Night Shift.
- **Un nœud Mac n'accepte pas les tâches cloud.** Une tâche que `ragon cloud` place sur un nœud Mac se termine en échec. Lancez les tâches cloud sur un nœud Linux.
- **Les automatisations planifiées s'exécutent uniquement sur Linux dans cette version.** Sur Mac et Windows, l'application de bureau enregistre une automatisation, mais ne l'exécute pas. Une correction est prévue pour 0.9.12.
- **Quand la connexion au nœud devient muette pendant une réponse, le client peut continuer à attendre sans fin.** Dans nos tests sous macOS et Windows, il attendait encore lorsque nous l'avons arrêté après 10 minutes. Arrêtez-le et reprenez la session. Si la connexion a été perdue dès le début, il n'y a peut-être pas de session à reprendre ; reposez alors la question. Il en est de même avec 0.9.10.1.
- **Sous Windows, les commandes et les modifications de fichiers prennent plus de temps.** Ragon démarre désormais PowerShell avant et après chaque commande, après chaque modification de fichier et à la fin d'une réponse. Sur un PC de test au démarrage de PowerShell lent, chaque démarrage prenait environ 1,8 seconde. Une correction est prévue pour 0.9.12.
- **Sous Windows, la désinstallation après une mise à jour laisse le dossier d'installation.** Si Ragon a été mis à jour avec `ragon update`, `ragon uninstall` laisse un fichier `.install.lock` vide dans ce dossier ; supprimez le dossier à la main. Il en est de même avec 0.9.10.1.
- **`ragon desk undo` ne fonctionne pas encore sous Windows.** Aucun instantané n'y est conservé avant que Ragon modifie un fichier ; faites donc d'abord vous-même une copie des fichiers importants.
- **Ask ne fait que conseiller dans 0.9.11.** Il explique et donne le lien vers la page où vous faites une modification, et il peut se tromper. Dans la vérification de sécurité et de qualité dans le navigateur, il a réussi 44 questions obligatoires sur 45 ; l'autre a échoué à cause de la configuration du test, et aucune action dangereuse n'a été vue.
