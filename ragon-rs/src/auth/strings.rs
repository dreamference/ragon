//! The string table of the login, account and session text (specs/DREAMFERENCE_AUTH.md §8.5).
//!
//! English, Portuguese, Spanish, German and French. The language comes from `LC_ALL`,
//! `LC_MESSAGES` and `LANG` in that order (the first one set and non-empty decides); a value that
//! names none of the five, or no value, gives English. Placeholders are `{0}`, `{1}`, … filled by
//! [`fmt`].

/// A language the table carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Pt,
    Es,
    De,
    Fr,
}

impl Lang {
    /// Every language of the table.
    pub const ALL: [Lang; 5] = [Lang::En, Lang::Pt, Lang::Es, Lang::De, Lang::Fr];

    /// The language a locale value names (`pt_BR.UTF-8`, `de`, `fr_CA`), if it is one of the five.
    pub fn from_locale(value: &str) -> Option<Lang> {
        let code: String = value.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase();
        match code.as_str() {
            "en" => Some(Lang::En),
            "pt" => Some(Lang::Pt),
            "es" => Some(Lang::Es),
            "de" => Some(Lang::De),
            "fr" => Some(Lang::Fr),
            _ => None,
        }
    }

    /// The language of the environment: the first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set
    /// and not empty decides; English when it names none of the five.
    pub fn detect() -> Lang {
        Lang::from_vars(|name| std::env::var(name).ok())
    }

    /// [`Lang::detect`] over a lookup function, for tests.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Lang {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|name| get(name))
            .find(|value| !value.is_empty())
            .and_then(|value| Lang::from_locale(&value))
            .unwrap_or(Lang::En)
    }

    /// The language's two-letter code (`en`, `pt`, `es`, `de`, `fr`).
    pub fn code(self) -> &'static str {
        ["en", "pt", "es", "de", "fr"][self.index()]
    }

    fn index(self) -> usize {
        self as usize
    }
}

macro_rules! table {
    ($($key:ident => [$en:expr, $pt:expr, $es:expr, $de:expr, $fr:expr],)*) => {
        /// A string of the table.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Key { $($key),* }

        impl Key {
            /// Every key of the table.
            pub const ALL: &'static [Key] = &[$(Key::$key),*];

            fn row(self) -> [&'static str; 5] {
                match self { $(Key::$key => [$en, $pt, $es, $de, $fr]),* }
            }
        }
    };
}

table! {
    WrongCredentials => [
        "Wrong username or password.",
        "Nome de usuário ou senha incorretos.",
        "Usuario o contraseña incorrectos.",
        "Benutzername oder Passwort falsch.",
        "Nom d'utilisateur ou mot de passe incorrect."],
    SignInPaused => [
        "Sign-in not accepted. After a failed attempt it is paused for {0}. Then check your username and password and try again.",
        "Entrada não aceita. Depois de uma tentativa sem sucesso, ela fica pausada por {0}. Em seguida, confira o nome de usuário e a senha e tente de novo.",
        "Inicio de sesión no aceptado. Tras un intento fallido queda en pausa durante {0}. Después, revise el usuario y la contraseña y vuelva a intentarlo.",
        "Anmeldung nicht angenommen. Nach einem Fehlversuch ist sie für {0} gesperrt. Prüfen Sie danach Benutzername und Passwort und versuchen Sie es erneut.",
        "Connexion non acceptée. Après un échec, elle est suspendue pendant {0}. Vérifiez ensuite le nom d'utilisateur et le mot de passe, puis réessayez."],
    NameTaken => [
        "That username is taken.",
        "Esse nome de usuário já está em uso.",
        "Ese nombre de usuario ya está en uso.",
        "Dieser Benutzername ist bereits vergeben.",
        "Ce nom d'utilisateur est déjà pris."],
    BadName => [
        "Usernames are 1-32 letters, digits, '.', '_' or '-'.",
        "Nomes de usuário têm de 1 a 32 letras, dígitos, '.', '_' ou '-'.",
        "Los nombres de usuario tienen de 1 a 32 letras, dígitos, '.', '_' o '-'.",
        "Benutzernamen bestehen aus 1-32 Buchstaben, Ziffern, '.', '_' oder '-'.",
        "Les noms d'utilisateur comptent de 1 à 32 lettres, chiffres, '.', '_' ou '-'."],
    PasswordChangeRequired => [
        "Choose a new password to sign in.",
        "Escolha uma nova senha para entrar.",
        "Elige una contraseña nueva para iniciar sesión.",
        "Wähle ein neues Passwort, um dich anzumelden.",
        "Choisissez un nouveau mot de passe pour vous connecter."],
    PasswordMismatch => [
        "The passwords do not match.",
        "As senhas não coincidem.",
        "Las contraseñas no coinciden.",
        "Die Passwörter stimmen nicht überein.",
        "Les mots de passe ne correspondent pas."],
    PhonesPairAgain => [
        "Phones need to pair again.",
        "Os celulares precisam ser pareados novamente.",
        "Los teléfonos deben emparejarse de nuevo.",
        "Telefone müssen erneut gekoppelt werden.",
        "Les téléphones doivent être appairés à nouveau."],
    NoTokens => [
        "The accounts server sent no tokens.",
        "O servidor de contas não enviou tokens.",
        "El servidor de cuentas no envió tokens.",
        "Der Kontenserver hat keine Tokens gesendet.",
        "Le serveur de comptes n'a envoyé aucun jeton."],
    ServerAnswered => [
        "The accounts server answered {0}.",
        "O servidor de contas respondeu {0}.",
        "El servidor de cuentas respondió {0}.",
        "Der Kontenserver antwortete {0}.",
        "Le serveur de comptes a répondu {0}."],
    FieldUsername => ["Username", "Nome de usuário", "Usuario", "Benutzername", "Nom d'utilisateur"],
    FieldPassword => ["Password", "Senha", "Contraseña", "Passwort", "Mot de passe"],
    FieldConfirmPassword => [
        "Confirm password", "Confirmar senha", "Confirmar contraseña", "Passwort bestätigen", "Confirmer le mot de passe"],
    FieldNewPassword => [
        "New password", "Nova senha", "Nueva contraseña", "Neues Passwort", "Nouveau mot de passe"],
    FieldConfirm => ["Confirm", "Confirmar", "Confirmar", "Bestätigen", "Confirmer"],
    SignInTitle => [
        "Sign in to {0}", "Entrar em {0}", "Iniciar sesión en {0}", "Bei {0} anmelden", "Se connecter à {0}"],
    OtherSignInWays => [
        "Esc: other ways to sign in", "Esc: outras formas de entrar", "Esc: otras formas de iniciar sesión",
        "Esc: andere Anmeldeoptionen", "Échap : autres modes de connexion"],
    OtherSignInWaysLine => [
        "Press Enter with no name for other ways to sign in",
        "Pressione Enter sem digitar um nome para ver outras formas de entrar",
        "Pulsa Intro sin escribir un nombre para ver otras formas de iniciar sesión",
        "Drücken Sie die Eingabetaste ohne Benutzernamen, um weitere Anmeldeoptionen anzuzeigen",
        "Appuyez sur Entrée sans saisir de nom pour voir les autres modes de connexion"],
    BackToPassword => [
        "Esc: back to password sign-in", "Esc: voltar à entrada com senha",
        "Esc: volver al inicio de sesión con contraseña", "Esc: zurück zur Anmeldung mit Passwort",
        "Échap : revenir à la connexion par mot de passe"],
    CompanySignIn => [
        "Sign in with company account",
        "Entrar com a conta da empresa",
        "Iniciar sesión con la cuenta de la empresa",
        "Mit dem Firmenkonto anmelden",
        "Se connecter avec le compte d'entreprise"],
    CompanyCode => [
        "Enter this code on the page that opened in your browser: {0}",
        "Introduza este código na página que abriu no navegador: {0}",
        "Introduzca este código en la página que se abrió en el navegador: {0}",
        "Geben Sie diesen Code auf der im Browser geöffneten Seite ein: {0}",
        "Saisissez ce code sur la page qui s’est ouverte dans votre navigateur : {0}"],
    CompanyWaiting => [
        "Waiting for you to sign in and approve in the browser.",
        "Aguardando você entrar e aprovar no navegador.",
        "Esperando a que inicie sesión y apruebe en el navegador.",
        "Warte darauf, dass Sie sich im Browser anmelden und bestätigen.",
        "En attente de votre connexion et de votre accord dans le navigateur."],
    CompanyCancel => ["Cancel", "Cancelar", "Cancelar", "Abbrechen", "Annuler"],
    CompanyTimedOut => [
        "The company sign-in took too long. Start again.",
        "A entrada pela empresa demorou demais. Comece de novo.",
        "El inicio de sesión de la empresa tardó demasiado. Empiece de nuevo.",
        "Die Firmenanmeldung hat zu lange gedauert. Bitte neu beginnen.",
        "La connexion d'entreprise a pris trop de temps. Recommencez."],
    CompanyInvalidReply => [
        "The server's sign-in reply could not be read.",
        "Não foi possível ler a resposta de entrada do servidor.",
        "No se pudo leer la respuesta de inicio de sesión del servidor.",
        "Die Anmeldeantwort des Servers konnte nicht gelesen werden.",
        "Impossible de lire la réponse de connexion du serveur."],
    CompanyDenied => [
        "The company sign-in was refused or cancelled.",
        "A entrada pela empresa foi recusada ou cancelada.",
        "El inicio de sesión de la empresa fue rechazado o cancelado.",
        "Die Firmenanmeldung wurde abgelehnt oder abgebrochen.",
        "La connexion d'entreprise a été refusée ou annulée."],
    SignInHint => [
        "With the username and password of your account",
        "Com o nome de usuário e a senha da sua conta",
        "Con el usuario y la contraseña de su cuenta",
        "Mit Benutzername und Passwort Ihres Kontos",
        "Avec le nom d'utilisateur et le mot de passe de votre compte"],
    CreateTitle => [
        "Create an account on {0}", "Criar uma conta em {0}", "Crear una cuenta en {0}",
        "Konto bei {0} erstellen", "Créer un compte sur {0}"],
    CreateHint => [
        "Choose a username and a password",
        "Escolha um nome de usuário e uma senha",
        "Elija un usuario y una contraseña",
        "Wählen Sie einen Benutzernamen und ein Passwort",
        "Choisissez un nom d'utilisateur et un mot de passe"],
    DeviceTitle => [
        "Sign in with a device code", "Entrar com um código de dispositivo",
        "Iniciar sesión con un código de dispositivo", "Mit einem Gerätecode anmelden",
        "Se connecter avec un code d'appareil"],
    DeviceHint => [
        "Sign in from another device with a one-time code",
        "Entre a partir de outro dispositivo com um código de uso único",
        "Inicie sesión desde otro dispositivo con un código de un solo uso",
        "Von einem anderen Gerät mit einem Einmalcode anmelden",
        "Connectez-vous depuis un autre appareil avec un code à usage unique"],
    ApiKeyTitle => [
        "Provide your own API key", "Informe sua própria chave de API",
        "Proporcione su propia clave de API", "Eigenen API-Schlüssel angeben", "Fournir votre propre clé d'API"],
    ApiKeyHint => [
        "Paste an API key minted with /apikey or by an admin",
        "Cole uma chave de API criada com /apikey ou por um administrador",
        "Pegue una clave de API creada con /apikey o por un administrador",
        "Fügen Sie einen mit /apikey oder von einem Admin erstellten API-Schlüssel ein",
        "Collez une clé d'API créée avec /apikey ou par un administrateur"],
    SignedIn => [
        "Signed in to {0} as {1}", "Conectado a {0} como {1}", "Sesión iniciada en {0} como {1}",
        "Bei {0} als {1} angemeldet", "Connecté à {0} en tant que {1}"],
    SignedInOnly => [
        "Signed in to {0}", "Conectado a {0}", "Sesión iniciada en {0}", "Bei {0} angemeldet", "Connecté à {0}"],
    FirstUserAdmin => [
        "You are the first user of {0} and its admin. Others can create accounts at the login screen; /users manages them.",
        "Você é o primeiro usuário de {0} e seu administrador. Outros podem criar contas na tela de login; /users as gerencia.",
        "Usted es el primer usuario de {0} y su administrador. Otros pueden crear cuentas en la pantalla de inicio de sesión; /users las gestiona.",
        "Sie sind der erste Benutzer von {0} und dessen Admin. Andere können auf dem Anmeldebildschirm Konten erstellen; /users verwaltet sie.",
        "Vous êtes le premier utilisateur de {0} et son administrateur. Les autres peuvent créer des comptes sur l'écran de connexion ; /users les gère."],
    SigningIn => ["Signing in…", "Entrando…", "Iniciando sesión…", "Anmeldung läuft…", "Connexion…"],
    PressEnterTo => ["Press Enter {0}", "Pressione Enter {0}", "Pulse Enter {0}", "Enter drücken: {0}", "Appuyez sur Entrée {0}"],
    ToContinue => ["to continue", "para continuar", "para continuar", "um fortzufahren", "pour continuer"],
    RetryOrBack => [
        "Press r to try again, Esc to go back",
        "Pressione r para tentar de novo, Esc para voltar",
        "Pulse r para reintentar, Esc para volver",
        "r drücken für einen neuen Versuch, Esc für zurück",
        "Appuyez sur r pour réessayer, Échap pour revenir"],
    FormKeys => [
        "Press Enter to continue, Tab for the next field, Esc to go back",
        "Pressione Enter para continuar, Tab para o próximo campo, Esc para voltar",
        "Pulse Enter para continuar, Tab para el siguiente campo, Esc para volver",
        "Enter zum Fortfahren, Tab für das nächste Feld, Esc für zurück",
        "Appuyez sur Entrée pour continuer, Tab pour le champ suivant, Échap pour revenir"],
    PlainHttp => [
        "{0} is reached over plain HTTP; the password is not sent.",
        "{0} é acessado por HTTP simples; a senha não será enviada.",
        "{0} se alcanza por HTTP sin cifrar; la contraseña no se enviará.",
        "{0} ist nur über unverschlüsseltes HTTP erreichbar; das Passwort wird nicht gesendet.",
        "{0} est joint en HTTP simple ; le mot de passe ne sera pas envoyé."],
    CouldNotStart => [
        "Could not start the sign-in.", "Não foi possível iniciar o login.", "No se pudo iniciar el inicio de sesión.",
        "Die Anmeldung konnte nicht gestartet werden.", "Impossible de démarrer la connexion."],
    CertUnreadable => [
        "Could not read the node's certificate.", "Não foi possível ler o certificado do nó.",
        "No se pudo leer el certificado del nodo.", "Das Zertifikat des Knotens konnte nicht gelesen werden.",
        "Impossible de lire le certificat du nœud."],
    CouldNotSave => [
        "Could not save the sign-in: {0}", "Não foi possível salvar o login: {0}",
        "No se pudo guardar el inicio de sesión: {0}", "Die Anmeldung konnte nicht gespeichert werden: {0}",
        "Impossible d'enregistrer la connexion : {0}"],
    SignedInAs => [
        "Signed in as {0} ({1})", "Conectado como {0} ({1})", "Sesión iniciada como {0} ({1})",
        "Angemeldet als {0} ({1})", "Connecté en tant que {0} ({1})"],
    SignedInAsAt => [
        "Signed in as {0} ({1}) at {2}", "Conectado como {0} ({1}) em {2}", "Sesión iniciada como {0} ({1}) en {2}",
        "Angemeldet als {0} ({1}) bei {2}", "Connecté en tant que {0} ({1}) sur {2}"],
    UsingApiKey => [
        "Using API key (the gate names its user on the first request).",
        "Usando chave de API (o portão informa o usuário na primeira requisição).",
        "Usando clave de API (la puerta indica su usuario en la primera solicitud).",
        "API-Schlüssel in Gebrauch (das Gate nennt den Benutzer bei der ersten Anfrage).",
        "Clé d'API utilisée (la passerelle nomme son utilisateur à la première requête)."],
    NotSignedIn => [
        "Not signed in. Run ragon login.", "Não conectado. Execute ragon login.",
        "Sin sesión iniciada. Ejecute ragon login.", "Nicht angemeldet. Führen Sie ragon login aus.",
        "Non connecté. Lancez ragon login."],
    Usage => ["Usage: {0}", "Uso: {0}", "Uso: {0}", "Verwendung: {0}", "Utilisation : {0}"],
    TypeWholeLine => [
        "/{0} was not sent: type the whole line and press Enter, so that the password stays as you type it.",
        "/{0} não foi enviado: digite a linha inteira e pressione Enter, para que a senha fique como você a digita.",
        "/{0} no se envió: escriba la línea completa y pulse Enter, para que la contraseña quede como la escribe.",
        "/{0} wurde nicht gesendet: Geben Sie die ganze Zeile ein und drücken Sie Enter, damit das Passwort bleibt, wie Sie es eingeben.",
        "/{0} n'a pas été envoyé : saisissez la ligne entière et appuyez sur Entrée, pour que le mot de passe reste tel que vous le saisissez."],
    SessionEnded => [
        "Not signed in, or the session ended. Run ragon login.",
        "Não conectado, ou a sessão terminou. Execute ragon login.",
        "Sin sesión iniciada, o la sesión terminó. Ejecute ragon login.",
        "Nicht angemeldet, oder die Sitzung ist beendet. Führen Sie ragon login aus.",
        "Non connecté, ou la session est terminée. Lancez ragon login."],
    NeedsAdmin => [
        "/users needs the admin role.", "/users exige o papel de administrador.",
        "/users requiere el rol de administrador.", "/users erfordert die Admin-Rolle.",
        "/users nécessite le rôle d'administrateur."],
    NodeAnswered => [
        "the node answered {0}", "o nó respondeu {0}", "el nodo respondió {0}", "der Knoten antwortete {0}",
        "le nœud a répondu {0}"],
    NothingToShow => [
        "Nothing to show.", "Nada para mostrar.", "Nada que mostrar.", "Nichts anzuzeigen.", "Rien à afficher."],
    NewApiKey => [
        "New API key (shown once): {0}", "Nova chave de API (mostrada uma vez): {0}",
        "Nueva clave de API (se muestra una vez): {0}", "Neuer API-Schlüssel (wird einmal angezeigt): {0}",
        "Nouvelle clé d'API (affichée une seule fois) : {0}"],
    Done => ["Done.", "Pronto.", "Hecho.", "Fertig.", "Terminé."],
    FirstAccount => [
        "{0} has no accounts yet. Create the first one: it is the admin of {0}.",
        "{0} ainda não tem contas. Crie a primeira: ela é a administradora de {0}.",
        "{0} aún no tiene cuentas. Cree la primera: será la administradora de {0}.",
        "{0} hat noch keine Konten. Erstellen Sie das erste: es ist der Admin von {0}.",
        "{0} n'a pas encore de compte. Créez le premier : il est l'administrateur de {0}."],
    FirstAccountElsewhere => [
        "{0} has no accounts yet. Its first account is made on {0} itself: run ragon in a terminal there, or ragon-admin node user add <name>. Running without sign-in until then.",
        "{0} ainda não tem contas. A primeira conta é criada no próprio {0}: execute ragon em um terminal lá, ou ragon-admin node user add <nome>. Até lá, sem login.",
        "{0} aún no tiene cuentas. La primera cuenta se crea en el propio {0}: ejecute ragon en una terminal allí, o ragon-admin node user add <nombre>. Hasta entonces, sin inicio de sesión.",
        "{0} hat noch keine Konten. Das erste Konto wird auf {0} selbst erstellt: Starten Sie dort ragon in einem Terminal oder ragon-admin node user add <Name>. Bis dahin ohne Anmeldung.",
        "{0} n'a pas encore de compte. Le premier compte se crée sur {0} même : lancez ragon dans un terminal là-bas, ou ragon-admin node user add <nom>. D'ici là, sans connexion."],
    NoAccounts => [
        "This node has no accounts.", "Este nó não tem contas.", "Este nodo no tiene cuentas.",
        "Dieser Knoten hat keine Konten.", "Ce nœud n'a aucun compte."],
    CreateFirstTitle => [
        "Create the first account on {0}", "Criar a primeira conta em {0}", "Crear la primera cuenta en {0}",
        "Das erste Konto auf {0} anlegen", "Créer le premier compte sur {0}"],
    CreateFirstHint => [
        "The first account is the admin of {0}. Choose a username and a password.",
        "A primeira conta é a administradora de {0}. Escolha um nome de usuário e uma senha.",
        "La primera cuenta es la administradora de {0}. Elija un nombre de usuario y una contraseña.",
        "Das erste Konto ist der Admin von {0}. Wählen Sie einen Benutzernamen und ein Passwort.",
        "Le premier compte est l'administrateur de {0}. Choisissez un nom d'utilisateur et un mot de passe."],
    EmptyPasswordAsk => [
        "Continue without a password?", "Continuar sem senha?", "¿Continuar sin contraseña?",
        "Ohne Passwort fortfahren?", "Continuer sans mot de passe ?"],
    AccountsUnreachable => [
        "The accounts server cannot be reached.", "Não foi possível contactar o servidor de contas.",
        "No se puede contactar con el servidor de cuentas.", "Der Kontenserver ist nicht erreichbar.",
        "Le serveur de comptes est injoignable."],
    AccountLabel => ["Account", "Conta", "Cuenta", "Konto", "Compte"],
    SignInAction => ["Sign in", "Entrar", "Iniciar sesión", "Anmelden", "Se connecter"],
    CreateAction => ["Create account", "Criar conta", "Crear cuenta", "Konto anlegen", "Créer le compte"],
    CreateInstead => [
        "Create an account", "Criar uma conta", "Crear una cuenta", "Ein Konto anlegen", "Créer un compte"],
    SignInInstead => [
        "I already have an account", "Já tenho uma conta", "Ya tengo una cuenta", "Ich habe schon ein Konto",
        "J'ai déjà un compte"],
    SignOutAction => ["Sign out", "Sair", "Cerrar sesión", "Abmelden", "Se déconnecter"],
    ContinueAction => ["Continue", "Continuar", "Continuar", "Fortfahren", "Continuer"],
    BackAction => ["Back", "Voltar", "Atrás", "Zurück", "Retour"],
    NotNowAction => ["Not now", "Agora não", "Ahora no", "Nicht jetzt", "Pas maintenant"],
    ReplacedTitle => [
        "{0} was replaced", "{0} foi substituído", "{0} fue reemplazado", "{0} wurde ersetzt", "{0} a été remplacé"],
    ReplacedAsk => [
        "{0} was replaced or set up again: its certificate is not the one this computer remembers. Trust the new one?",
        "{0} foi substituído ou configurado de novo: o certificado não é o que este computador guardou. Confiar no novo?",
        "{0} fue reemplazado o configurado de nuevo: su certificado no es el que este equipo recuerda. ¿Confiar en el nuevo?",
        "{0} wurde ersetzt oder neu eingerichtet: Sein Zertifikat ist nicht das, das dieser Computer kennt. Dem neuen vertrauen?",
        "{0} a été remplacé ou réinstallé : son certificat n'est pas celui que cet ordinateur connaît. Faire confiance au nouveau ?"],
    TrustAction => [
        "Trust the new one", "Confiar no novo", "Confiar en el nuevo", "Dem neuen vertrauen", "Faire confiance au nouveau"],
    RetryAction => ["Try again", "Tentar novamente", "Reintentar", "Erneut versuchen", "Réessayer"],
    TrustAsk => [
        "{0} shows the fingerprint {1}. Trust it?",
        "{0} mostra a impressão digital {1}. Confiar?",
        "{0} muestra la huella digital {1}. ¿Confiar?",
        "{0} zeigt den Fingerabdruck {1}. Vertrauen?",
        "{0} présente l'empreinte {1}. Lui faire confiance ?"],
    ReplaceSignInAsk => [
        "This replaces your sign-in at {0}. Continue?",
        "Isto substitui sua sessão em {0}. Continuar?",
        "Esto reemplaza su sesión en {0}. ¿Continuar?",
        "Das ersetzt Ihre Anmeldung bei {0}. Fortfahren?",
        "Cela remplace votre connexion à {0}. Continuer ?"],
    ConfirmWithFlags => [
        "{0} shows the fingerprint {1}. To confirm, run the command again with {2}.",
        "{0} mostra a impressão digital {1}. Para confirmar, execute o comando de novo com {2}.",
        "{0} muestra la huella digital {1}. Para confirmar, ejecute el comando de nuevo con {2}.",
        "{0} zeigt den Fingerabdruck {1}. Zum Bestätigen führen Sie den Befehl erneut mit {2} aus.",
        "{0} présente l'empreinte {1}. Pour confirmer, relancez la commande avec {2}."],
    OtherFingerprint => [
        "{0} shows the fingerprint {1}, not the one you confirmed. Nothing was changed.",
        "{0} mostra a impressão digital {1}, não a que você confirmou. Nada foi alterado.",
        "{0} muestra la huella digital {1}, no la que usted confirmó. No se cambió nada.",
        "{0} zeigt den Fingerabdruck {1}, nicht den bestätigten. Nichts wurde geändert.",
        "{0} présente l'empreinte {1}, pas celle que vous avez confirmée. Rien n'a été modifié."],
    OtherSignInStored => [
        "The stored sign-in is not the one you agreed to replace. Nothing was changed.",
        "A sessão guardada não é a que você aceitou substituir. Nada foi alterado.",
        "La sesión guardada no es la que usted aceptó reemplazar. No se cambió nada.",
        "Die gespeicherte Anmeldung ist nicht die, deren Ersatz Sie zugestimmt haben. Nichts wurde geändert.",
        "La connexion enregistrée n'est pas celle que vous avez accepté de remplacer. Rien n'a été modifié."],
    SignInToReplace => [
        "You are signed in at {0}. Sign in at the new primary to replace that.",
        "Você está conectado em {0}. Entre no novo primário para substituir isso.",
        "Tiene una sesión en {0}. Inicie sesión en el nuevo primario para reemplazarla.",
        "Sie sind bei {0} angemeldet. Melden Sie sich beim neuen Primärknoten an, um das zu ersetzen.",
        "Vous êtes connecté à {0}. Connectez-vous au nouveau nœud principal pour remplacer cela."],
    OtherAccount => [
        "Another account or key is signed in at {0}. To replace it, run ragon login --replace.",
        "Outra conta ou chave está conectada em {0}. Para substituí-la, execute ragon login --replace.",
        "Hay otra cuenta o clave con sesión en {0}. Para reemplazarla, ejecute ragon login --replace.",
        "Bei {0} ist ein anderes Konto oder ein anderer Schlüssel angemeldet. Zum Ersetzen führen Sie ragon login --replace aus.",
        "Un autre compte ou une autre clé est connecté à {0}. Pour le remplacer, exécutez ragon login --replace."],
    KeyRefused => [
        "{0} did not accept this key ({1}). Nothing was changed.",
        "{0} não aceitou esta chave ({1}). Nada foi alterado.",
        "{0} no aceptó esta clave ({1}). No se cambió nada.",
        "{0} hat diesen Schlüssel nicht angenommen ({1}). Nichts wurde geändert.",
        "{0} n'a pas accepté cette clé ({1}). Rien n'a été modifié."],
    PrimaryConfirmed => [
        "This computer uses {0} ({1}).", "Este computador usa {0} ({1}).", "Este equipo usa {0} ({1}).",
        "Dieser Computer verwendet {0} ({1}).", "Cet ordinateur utilise {0} ({1})."],
    FormerSessionStays => [
        "Your former session at {0} could not be ended there; it stays valid until it is ended on {0}.",
        "Sua sessão anterior em {0} não pôde ser encerrada lá; ela continua válida até ser encerrada em {0}.",
        "Su sesión anterior en {0} no se pudo cerrar allí; sigue siendo válida hasta que se cierre en {0}.",
        "Ihre frühere Sitzung bei {0} konnte dort nicht beendet werden; sie bleibt gültig, bis sie auf {0} beendet wird.",
        "Votre ancienne session à {0} n'a pas pu y être fermée ; elle reste valable jusqu'à sa fermeture sur {0}."],
    UnlinkedList => [
        "No longer linked: {0}.", "Não está mais vinculado: {0}.", "Ya no está vinculado: {0}.",
        "Nicht mehr verknüpft: {0}.", "N'est plus lié : {0}."],
    NothingChanged => [
        "Nothing was changed.", "Nada foi alterado.", "No se cambió nada.", "Nichts wurde geändert.",
        "Rien n'a été modifié."],
    EnvironmentKeySet => [
        "RAGON_API_KEY is set. Unset it to change the stored sign-in.",
        "RAGON_API_KEY está definida. Remova-a para alterar a sessão guardada.",
        "RAGON_API_KEY está definida. Quítela para cambiar la sesión guardada.",
        "RAGON_API_KEY ist gesetzt. Entfernen Sie sie, um die gespeicherte Anmeldung zu ändern.",
        "RAGON_API_KEY est définie. Supprimez-la pour changer la connexion enregistrée."],
    DeviceCodeOpen => [
        "Open {0} and enter {1}.", "Abra {0} e digite {1}.", "Abra {0} e introduzca {1}.",
        "Öffnen Sie {0} und geben Sie {1} ein.", "Ouvrez {0} et saisissez {1}."],
    OwnPrimaryOnly => [
        "This machine is part of a cluster and signs in only at its own primary.",
        "Esta máquina faz parte de um cluster e entra apenas no seu próprio primário.",
        "Esta máquina forma parte de un clúster e inicia sesión solo en su propio primario.",
        "Dieser Rechner gehört zu einem Cluster und meldet sich nur bei dessen Primärknoten an.",
        "Cette machine fait partie d'un cluster et se connecte seulement à son propre nœud principal."],
    // The one primary, as the desktop app and the editor say it.
    PrimaryFingerprint => [
        "Fingerprint: {0}",
        "Impressão digital: {0}",
        "Huella digital: {0}",
        "Fingerabdruck: {0}",
        "Empreinte : {0}"],
    FirstTrustTitle => [
        "Use {0}?",
        "Usar {0}?",
        "¿Usar {0}?",
        "{0} verwenden?",
        "Utiliser {0} ?"],
    FirstTrustAsk => [
        "Compare the fingerprint with the one that {0} shows in Admin, under Nodes. You are asked this once; from then on only the machine that proves it gets your sign-in.",
        "Compare a impressão digital com a que {0} mostra em Admin, em Nós. Isto é perguntado uma vez; depois, só a máquina que a comprova recebe o seu acesso.",
        "Compare la huella digital con la que {0} muestra en Admin, en Nodos. Se pregunta una sola vez; después, solo la máquina que la demuestra recibe su inicio de sesión.",
        "Vergleichen Sie den Fingerabdruck mit dem, den {0} unter Admin bei den Knoten zeigt. Das wird einmal gefragt; danach erhält nur die Maschine, die ihn beweist, Ihre Anmeldung.",
        "Comparez l'empreinte avec celle que {0} affiche dans Admin, sous Nœuds. La question est posée une seule fois ; ensuite, seule la machine qui la prouve reçoit votre connexion."],
    ReplacesSignIn => [
        "This replaces your sign-in at {0}.",
        "Isto substitui o seu acesso em {0}.",
        "Esto reemplaza su sesión en {0}.",
        "Das ersetzt Ihre Anmeldung bei {0}.",
        "Cela remplace votre connexion à {0}."],
    IdentityChangedTitle => [
        "The identity of {0} changed",
        "A identidade de {0} mudou",
        "La identidad de {0} cambió",
        "Die Identität von {0} hat sich geändert",
        "L'identité de {0} a changé"],
    IdentityChangedAsk => [
        "This cluster's identity changed, so nothing was sent to it. Compare the new fingerprint with the one that {0} shows in Admin, under Nodes, then sign in again.",
        "A identidade deste cluster mudou, por isso nada foi enviado a ele. Compare a nova impressão digital com a que {0} mostra em Admin, em Nós, e entre novamente.",
        "La identidad de este clúster cambió, así que no se le envió nada. Compare la nueva huella digital con la que {0} muestra en Admin, en Nodos, y vuelva a iniciar sesión.",
        "Die Identität dieses Clusters hat sich geändert, daher wurde ihm nichts gesendet. Vergleichen Sie den neuen Fingerabdruck mit dem, den {0} unter Admin bei den Knoten zeigt, und melden Sie sich neu an.",
        "L'identité de ce cluster a changé, donc rien ne lui a été envoyé. Comparez la nouvelle empreinte avec celle que {0} affiche dans Admin, sous Nœuds, puis reconnectez-vous."],
    SignInAgainAction => [
        "Sign in again",
        "Entrar novamente",
        "Volver a iniciar sesión",
        "Neu anmelden",
        "Se reconnecter"],
    SignInElsewhereAction => [
        "Sign in at another primary",
        "Entrar em outro nó principal",
        "Iniciar sesión en otro nodo principal",
        "Bei einem anderen Hauptknoten anmelden",
        "Se connecter à un autre nœud principal"],
    LookingAtPrimary => [
        "Asking {0} who it is…",
        "Perguntando a {0} quem é…",
        "Preguntando a {0} quién es…",
        "{0} wird gefragt, wer es ist…",
        "Vérification de l'identité de {0}…"],
    NoIdentity => [
        "{0} did not prove who it is, so you cannot sign in there.",
        "{0} não comprovou quem é, por isso não é possível entrar ali.",
        "{0} no demostró quién es, así que no se puede iniciar sesión allí.",
        "{0} hat nicht bewiesen, wer es ist; eine Anmeldung dort ist nicht möglich.",
        "{0} n'a pas prouvé son identité ; il n'est pas possible de s'y connecter."],
    SignInInTerminal => [
        "{0} takes no username and password here. Sign in from a terminal: {1}",
        "{0} não aceita nome de usuário e senha aqui. Entre por um terminal: {1}",
        "{0} no acepta aquí usuario y contraseña. Inicie sesión desde un terminal: {1}",
        "{0} nimmt hier keinen Benutzernamen und kein Passwort an. Melden Sie sich in einem Terminal an: {1}",
        "{0} n'accepte pas ici de nom d'utilisateur ni de mot de passe. Connectez-vous depuis un terminal : {1}"],
    UnlinkedTitle => [
        "You now use {0}",
        "Agora você usa {0}",
        "Ahora usa {0}",
        "Sie verwenden jetzt {0}",
        "Vous utilisez maintenant {0}"],
    UnlinkedNote => [
        "These used your old sign-in and stopped. Set them up again to use them here:",
        "Estes usavam o seu acesso anterior e pararam. Configure-os de novo para usá-los aqui:",
        "Estos usaban su sesión anterior y se detuvieron. Configúrelos de nuevo para usarlos aquí:",
        "Diese nutzten Ihre alte Anmeldung und wurden beendet. Richten Sie sie neu ein, um sie hier zu nutzen:",
        "Ces éléments utilisaient votre ancienne connexion et se sont arrêtés. Configurez-les de nouveau pour les utiliser ici :"],
}

/// The text of `key` in `lang`, placeholders unfilled.
pub fn text(lang: Lang, key: Key) -> &'static str {
    key.row()[lang.index()]
}

/// The text of `key` in `lang` with `{0}`, `{1}`, … replaced by `args`.
pub fn fmt_in(lang: Lang, key: Key, args: &[&str]) -> String {
    let mut out = text(lang, key).to_string();
    for (i, arg) in args.iter().enumerate() {
        out = out.replace(&format!("{{{i}}}"), arg);
    }
    out
}

/// The text of `key` in the environment's language.
pub fn t(key: Key) -> &'static str {
    text(Lang::detect(), key)
}

/// [`fmt_in`] in the environment's language.
pub fn fmt(key: Key, args: &[&str]) -> String {
    fmt_in(Lang::detect(), key, args)
}
