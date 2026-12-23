-- The accounts store schema of release 0.9.10 (sqlite_master in creation order, made by AccountsStore and AccountsOauth at v0.9.10).
-- tests/test_accounts_enterprise_upgrade.py builds a 0.9.10 store from it.
CREATE TABLE users (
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
CREATE UNIQUE INDEX users_name ON users(username_lower) WHERE removed IS NULL;
CREATE TABLE tokens (
    token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, client_id TEXT NOT NULL,
    machine TEXT NOT NULL, created REAL NOT NULL, last_use REAL, revoked REAL
);
CREATE TABLE keys (
    key_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, key_name TEXT NOT NULL,
    created REAL NOT NULL, last_use REAL, revoked REAL
);
CREATE UNIQUE INDEX keys_name ON keys(user_id, key_name) WHERE revoked IS NULL;
CREATE TABLE key_references (
    key_hash TEXT PRIMARY KEY NOT NULL, key_ref TEXT UNIQUE NOT NULL
);
CREATE TRIGGER assign_key_reference
AFTER INSERT ON keys
BEGIN
    INSERT INTO key_references (key_hash, key_ref)
        VALUES (NEW.key_hash, lower(hex(randomblob(16))));
END;
CREATE TRIGGER delete_key_reference
AFTER DELETE ON keys
BEGIN
    DELETE FROM key_references WHERE key_hash = OLD.key_hash;
END;
CREATE TABLE admin_key_expiry (
    key_hash TEXT PRIMARY KEY, expires REAL NOT NULL
);
CREATE TRIGGER revoke_admin_keys_on_role_loss
AFTER UPDATE OF role, removed ON users
WHEN OLD.role = 'admin' AND OLD.removed IS NULL AND (NEW.role <> 'admin' OR NEW.removed IS NOT NULL)
BEGIN
    UPDATE keys SET revoked = CAST(strftime('%s', 'now') AS REAL)
        WHERE user_id = OLD.user_id AND revoked IS NULL
        AND key_hash IN (SELECT key_hash FROM admin_key_expiry);
END;
CREATE TRIGGER delete_admin_key_expiry
AFTER DELETE ON keys
BEGIN
    DELETE FROM admin_key_expiry WHERE key_hash = OLD.key_hash;
END;
CREATE TRIGGER free_expired_admin_key_name
BEFORE INSERT ON keys
BEGIN
    UPDATE keys SET revoked = NEW.created
        WHERE user_id = NEW.user_id AND key_name = NEW.key_name AND revoked IS NULL
        AND key_hash IN (SELECT key_hash FROM admin_key_expiry WHERE expires <= NEW.created);
END;
CREATE TABLE non_binding_keys (
    key_hash TEXT PRIMARY KEY
);
CREATE TRIGGER delete_non_binding_key
AFTER DELETE ON keys
BEGIN
    DELETE FROM non_binding_keys WHERE key_hash = OLD.key_hash;
END;
CREATE TABLE device_codes (
    code_hash TEXT PRIMARY KEY, user_code TEXT NOT NULL, client_id TEXT NOT NULL,
    expires REAL NOT NULL, approved_user_id TEXT, consumed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE bindings (
    chat_kind TEXT NOT NULL, chat_identity TEXT NOT NULL, user_id TEXT NOT NULL,
    created REAL NOT NULL, PRIMARY KEY (chat_kind, chat_identity)
);
CREATE TABLE pairing_codes (
    code TEXT PRIMARY KEY, user_id TEXT NOT NULL, chat_kind TEXT NOT NULL,
    expires REAL NOT NULL, consumed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE usage (
    day TEXT NOT NULL, user_id TEXT NOT NULL, client_kind TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 0, input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, user_id, client_kind)
);
CREATE TABLE forgejo_clients (
    client_id TEXT PRIMARY KEY, node_id TEXT NOT NULL, secret_hash TEXT NOT NULL,
    redirect_uris TEXT NOT NULL, updated REAL NOT NULL
);
CREATE TABLE binding_credentials (
    chat_kind TEXT NOT NULL, chat_identity TEXT NOT NULL, key_hash TEXT NOT NULL UNIQUE,
    PRIMARY KEY (chat_kind, chat_identity)
);
CREATE TRIGGER forget_deleted_binding AFTER DELETE ON bindings BEGIN
    DELETE FROM binding_credentials
    WHERE chat_kind = OLD.chat_kind AND chat_identity = OLD.chat_identity;
END;
CREATE TRIGGER forget_updated_binding AFTER UPDATE ON bindings BEGIN
    DELETE FROM binding_credentials
    WHERE chat_kind = OLD.chat_kind AND chat_identity = OLD.chat_identity;
END;
CREATE TRIGGER revoke_binding_credential AFTER DELETE ON binding_credentials BEGIN
    UPDATE keys SET revoked = CAST(strftime('%s', 'now') AS REAL)
    WHERE key_hash = OLD.key_hash AND revoked IS NULL;
END;
CREATE TABLE unauthenticated_usage (
    day TEXT NOT NULL, node_id TEXT NOT NULL, client_kind TEXT NOT NULL, source TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, node_id, client_kind, source)
);
