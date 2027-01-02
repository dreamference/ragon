-- What every open of the accounts store by release 0.9.12 runs (its accounts_store.py, SCHEMA).
CREATE TABLE IF NOT EXISTS users (
    user_id TEXT PRIMARY KEY,
    username TEXT NOT NULL,
    username_lower TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL,
    service INTEGER NOT NULL DEFAULT 0,
    must_change INTEGER NOT NULL DEFAULT 0,
    created REAL NOT NULL,
    removed REAL
);
CREATE UNIQUE INDEX IF NOT EXISTS users_name ON users(username_lower) WHERE removed IS NULL;
CREATE TABLE IF NOT EXISTS tokens (
    token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, client_id TEXT NOT NULL,
    machine TEXT NOT NULL, created REAL NOT NULL, last_use REAL, revoked REAL
);
CREATE TABLE IF NOT EXISTS browser_password_attempts (
    account TEXT NOT NULL, source TEXT NOT NULL, failures INTEGER NOT NULL, until REAL NOT NULL,
    PRIMARY KEY (account, source)
);
CREATE INDEX IF NOT EXISTS browser_attempt_expiry ON browser_password_attempts(until);
CREATE TABLE IF NOT EXISTS browser_devices (
    cookie_hash TEXT PRIMARY KEY, session_id INTEGER NOT NULL UNIQUE, user_id TEXT NOT NULL,
    last_use REAL NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS browser_password_failures (
    account TEXT NOT NULL, at REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS browser_failure_account ON browser_password_failures(account, at);
CREATE TRIGGER IF NOT EXISTS forget_deleted_browser AFTER DELETE ON tokens BEGIN
    DELETE FROM browser_devices WHERE session_id = OLD.rowid;
END;
CREATE TRIGGER IF NOT EXISTS forget_revoked_browser AFTER UPDATE OF revoked ON tokens
WHEN NEW.revoked IS NOT NULL BEGIN
    DELETE FROM browser_devices WHERE session_id = NEW.rowid;
END;
CREATE TABLE IF NOT EXISTS keys (
    key_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, key_name TEXT NOT NULL,
    created REAL NOT NULL, last_use REAL, revoked REAL
);
CREATE UNIQUE INDEX IF NOT EXISTS keys_name ON keys(user_id, key_name) WHERE revoked IS NULL;
CREATE TABLE IF NOT EXISTS key_references (
    key_hash TEXT PRIMARY KEY NOT NULL, key_ref TEXT UNIQUE NOT NULL
);
CREATE TRIGGER IF NOT EXISTS assign_key_reference
AFTER INSERT ON keys
BEGIN
    INSERT INTO key_references (key_hash, key_ref)
        VALUES (NEW.key_hash, lower(hex(randomblob(16))));
END;
CREATE TRIGGER IF NOT EXISTS delete_key_reference
AFTER DELETE ON keys
BEGIN
    DELETE FROM key_references WHERE key_hash = OLD.key_hash;
END;
INSERT INTO key_references (key_hash, key_ref)
    SELECT key_hash, lower(hex(randomblob(16))) FROM keys
    WHERE revoked IS NULL
    AND key_hash NOT IN (SELECT key_hash FROM key_references);
CREATE TABLE IF NOT EXISTS admin_key_expiry (
    key_hash TEXT PRIMARY KEY, expires REAL NOT NULL
);
CREATE TRIGGER IF NOT EXISTS revoke_admin_keys_on_role_loss
AFTER UPDATE OF role, removed ON users
WHEN OLD.role = 'admin' AND OLD.removed IS NULL AND (NEW.role <> 'admin' OR NEW.removed IS NOT NULL)
BEGIN
    UPDATE keys SET revoked = CAST(strftime('%s', 'now') AS REAL)
        WHERE user_id = OLD.user_id AND revoked IS NULL
        AND key_hash IN (SELECT key_hash FROM admin_key_expiry);
END;
CREATE TRIGGER IF NOT EXISTS delete_admin_key_expiry
AFTER DELETE ON keys
BEGIN
    DELETE FROM admin_key_expiry WHERE key_hash = OLD.key_hash;
END;
CREATE TRIGGER IF NOT EXISTS free_expired_admin_key_name
BEFORE INSERT ON keys
BEGIN
    UPDATE keys SET revoked = NEW.created
        WHERE user_id = NEW.user_id AND key_name = NEW.key_name AND revoked IS NULL
        AND key_hash IN (SELECT key_hash FROM admin_key_expiry WHERE expires <= NEW.created);
END;
CREATE TABLE IF NOT EXISTS non_binding_keys (
    key_hash TEXT PRIMARY KEY
);
CREATE TRIGGER IF NOT EXISTS delete_non_binding_key
AFTER DELETE ON keys
BEGIN
    DELETE FROM non_binding_keys WHERE key_hash = OLD.key_hash;
END;
CREATE TABLE IF NOT EXISTS device_codes (
    code_hash TEXT PRIMARY KEY, user_code TEXT NOT NULL, client_id TEXT NOT NULL,
    expires REAL NOT NULL, approved_user_id TEXT, consumed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS bindings (
    chat_kind TEXT NOT NULL, chat_identity TEXT NOT NULL, user_id TEXT NOT NULL,
    created REAL NOT NULL, PRIMARY KEY (chat_kind, chat_identity)
);
CREATE TABLE IF NOT EXISTS pairing_codes (
    code TEXT PRIMARY KEY, user_id TEXT NOT NULL, chat_kind TEXT NOT NULL,
    expires REAL NOT NULL, consumed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS usage (
    day TEXT NOT NULL, user_id TEXT NOT NULL, client_kind TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 0, input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, user_id, client_kind)
);
CREATE TABLE IF NOT EXISTS provider_suspensions (
    user_id TEXT PRIMARY KEY, since REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS forgejo_clients (
    client_id TEXT PRIMARY KEY, node_id TEXT NOT NULL, secret_hash TEXT NOT NULL,
    redirect_uris TEXT NOT NULL, updated REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS pairing_requests (
    id TEXT PRIMARY KEY, receipt_hash TEXT UNIQUE, node_id TEXT NOT NULL,
    public_key TEXT NOT NULL, code TEXT, expires REAL NOT NULL,
    approved_at REAL, admin_id TEXT, admin_name TEXT, used_at REAL
);
CREATE INDEX IF NOT EXISTS pairing_requests_pending ON pairing_requests(expires)
    WHERE approved_at IS NULL;
CREATE INDEX IF NOT EXISTS pairing_requests_active_node ON pairing_requests(node_id, expires)
    WHERE used_at IS NULL;
CREATE TABLE IF NOT EXISTS pairing_service_keys (
    request_id TEXT PRIMARY KEY, key_hash TEXT NOT NULL UNIQUE, envelope BLOB NOT NULL
);
CREATE TRIGGER IF NOT EXISTS pairing_service_key_used AFTER UPDATE OF last_use, revoked ON keys
    WHEN (OLD.last_use IS NULL AND NEW.last_use IS NOT NULL)
      OR (OLD.revoked IS NULL AND NEW.revoked IS NOT NULL)
    BEGIN DELETE FROM pairing_service_keys WHERE key_hash = NEW.key_hash; END;
CREATE TRIGGER IF NOT EXISTS pairing_service_key_removed AFTER DELETE ON keys
    BEGIN DELETE FROM pairing_service_keys WHERE key_hash = OLD.key_hash; END;
CREATE TRIGGER IF NOT EXISTS pairing_service_key_closed AFTER UPDATE OF receipt_hash ON pairing_requests
    WHEN NEW.receipt_hash IS NULL
    BEGIN DELETE FROM pairing_service_keys WHERE request_id = NEW.id; END;
CREATE TABLE IF NOT EXISTS pairing_audit_due (
    id TEXT PRIMARY KEY, tried INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS pairing_overflow (singleton INTEGER PRIMARY KEY CHECK (singleton = 1));
