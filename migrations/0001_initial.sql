CREATE TABLE users (id uuid PRIMARY KEY, subject text UNIQUE NOT NULL, created_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE accounts (
 id uuid PRIMARY KEY, owner_id uuid NOT NULL REFERENCES users(id), expected_phone text NOT NULL,
 phone text, state text NOT NULL DEFAULT 'waiting_worker', desired_state text NOT NULL DEFAULT 'active',
 status jsonb NOT NULL DEFAULT '{}', updated_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(owner_id,id), UNIQUE(owner_id,expected_phone)
);
CREATE TABLE grants (
 id uuid PRIMARY KEY, owner_id uuid NOT NULL REFERENCES users(id), client_id text NOT NULL,
 label text NOT NULL, session_id text NOT NULL DEFAULT '', can_send boolean NOT NULL DEFAULT false, revoked_at timestamptz,
 key_hash text UNIQUE, created_at timestamptz NOT NULL DEFAULT now(), UNIQUE(owner_id,id), UNIQUE(owner_id,client_id,session_id)
);
CREATE TABLE sources (
 id uuid PRIMARY KEY, owner_id uuid NOT NULL, account_id uuid NOT NULL,
 kind text NOT NULL CHECK(kind IN ('personal','group','channel')), source_id text NOT NULL,
 display_name text NOT NULL DEFAULT '', metadata jsonb NOT NULL DEFAULT '{}',
 history_gap text NOT NULL DEFAULT 'Only available linked-device history is retained', checkpoint bigint,
 UNIQUE(owner_id,account_id,kind,source_id), UNIQUE(owner_id,account_id,id),
 FOREIGN KEY(owner_id,account_id) REFERENCES accounts(owner_id,id) ON DELETE CASCADE
);
CREATE INDEX sources_lookup ON sources(owner_id,account_id,lower(display_name));
CREATE INDEX source_phone ON sources(owner_id,account_id,source_id);
CREATE TABLE messages (
 id uuid PRIMARY KEY, owner_id uuid NOT NULL, account_id uuid NOT NULL, source uuid NOT NULL,
 protocol_id text NOT NULL, sender text NOT NULL, from_me boolean NOT NULL,
 timestamp timestamptz NOT NULL, expires_at timestamptz NOT NULL, body text NOT NULL DEFAULT '',
 kind text NOT NULL DEFAULT 'text', media_id uuid, server_id bigint, history boolean NOT NULL DEFAULT false,
 deleted boolean NOT NULL DEFAULT false, anchor jsonb NOT NULL DEFAULT '{}',
 search tsvector GENERATED ALWAYS AS (to_tsvector('simple', body)) STORED,
 UNIQUE(owner_id,account_id,source,sender,protocol_id), UNIQUE(owner_id,account_id,id),
 FOREIGN KEY(owner_id,account_id,source) REFERENCES sources(owner_id,account_id,id) ON DELETE CASCADE
);
CREATE INDEX messages_search ON messages USING gin(search);
CREATE INDEX messages_page ON messages(owner_id,account_id,source,timestamp DESC,id DESC);
CREATE INDEX messages_expiry ON messages(expires_at);
CREATE TABLE media (
 id uuid PRIMARY KEY, owner_id uuid NOT NULL, account_id uuid NOT NULL,
 kind text NOT NULL, mime text NOT NULL, filename text NOT NULL DEFAULT '', size bigint NOT NULL,
 descriptor bytea, content bytea, expires_at timestamptz NOT NULL DEFAULT now()+interval '90 days',
 UNIQUE(owner_id,account_id,id), FOREIGN KEY(owner_id,account_id) REFERENCES accounts(owner_id,id) ON DELETE CASCADE
);
ALTER TABLE messages ADD FOREIGN KEY(owner_id,account_id,media_id) REFERENCES media(owner_id,account_id,id);
CREATE TABLE jobs (
 id uuid PRIMARY KEY, owner_id uuid NOT NULL, account_id uuid NOT NULL, kind text NOT NULL,
 payload jsonb NOT NULL, state text NOT NULL DEFAULT 'queued', result jsonb NOT NULL DEFAULT '{}',
 created_at timestamptz NOT NULL DEFAULT now(), updated_at timestamptz NOT NULL DEFAULT now(),
 FOREIGN KEY(owner_id,account_id) REFERENCES accounts(owner_id,id) ON DELETE CASCADE
);
CREATE INDEX jobs_pending ON jobs(account_id,state,created_at);
CREATE TABLE outbox (
 id uuid PRIMARY KEY, owner_id uuid NOT NULL, account_id uuid NOT NULL, grant_id uuid NOT NULL,
 idempotency_key text NOT NULL, protocol_id text NOT NULL, recipient text NOT NULL, payload jsonb NOT NULL,
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','dispatching','unknown','server_ack','delivered','read','failed','cancelled')),
 receipt jsonb NOT NULL DEFAULT '{}', created_at timestamptz NOT NULL DEFAULT now(), updated_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(owner_id,account_id,idempotency_key), UNIQUE(account_id,protocol_id),
 FOREIGN KEY(owner_id,account_id) REFERENCES accounts(owner_id,id) ON DELETE CASCADE,
 FOREIGN KEY(owner_id,grant_id) REFERENCES grants(owner_id,id)
);
CREATE INDEX outbox_pending ON outbox(account_id,state,created_at);
CREATE TABLE history_chunks (
 owner_id uuid NOT NULL, account_id uuid NOT NULL, protocol_id text NOT NULL,
 content bytea NOT NULL, processed boolean NOT NULL DEFAULT false, created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(account_id,protocol_id), FOREIGN KEY(owner_id,account_id) REFERENCES accounts(owner_id,id) ON DELETE CASCADE
);
CREATE TABLE browser_sessions (
 hash text PRIMARY KEY, owner_id uuid NOT NULL REFERENCES users(id), tokens bytea NOT NULL,
 expires_at timestamptz NOT NULL, csrf text NOT NULL
);
CREATE TABLE oauth_flows (hash text PRIMARY KEY, verifier bytea NOT NULL, nonce text NOT NULL, expires_at timestamptz NOT NULL);
CREATE TABLE rate_buckets (key text NOT NULL, bucket bigint NOT NULL, count integer NOT NULL, PRIMARY KEY(key,bucket));
DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['accounts','grants','sources','messages','media','jobs','outbox','history_chunks','browser_sessions'] LOOP
  EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
  EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY',t);
  EXECUTE format('CREATE POLICY tenant ON %I USING (owner_id = nullif(current_setting(''app.owner_id'',true),'''')::uuid) WITH CHECK (owner_id = nullif(current_setting(''app.owner_id'',true),'''')::uuid)',t);
 END LOOP;
END $$;
CREATE TABLE deletions(owner_id uuid NOT NULL,account_id uuid NOT NULL,source uuid NOT NULL,protocol_id text NOT NULL,from_me boolean NOT NULL,sender text NOT NULL,PRIMARY KEY(account_id,source,protocol_id,from_me,sender),FOREIGN KEY(owner_id,account_id,source) REFERENCES sources(owner_id,account_id,id) ON DELETE CASCADE);
ALTER TABLE deletions ENABLE ROW LEVEL SECURITY;
ALTER TABLE deletions FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON deletions USING(owner_id=nullif(current_setting('app.owner_id',true),'')::uuid) WITH CHECK(owner_id=nullif(current_setting('app.owner_id',true),'')::uuid);
ALTER TABLE messages DROP CONSTRAINT messages_owner_id_account_id_media_id_fkey;
-- An attachment purge must clear references before deleting bytes.
ALTER TABLE messages ADD FOREIGN KEY(owner_id,account_id,media_id) REFERENCES media(owner_id,account_id,id) ON DELETE SET NULL (media_id);
-- The API may locate high-entropy credentials without exposing other tenants' rows.
CREATE FUNCTION session_owner(token_hash text) RETURNS uuid LANGUAGE sql SECURITY DEFINER SET search_path=public AS $$ SELECT owner_id FROM browser_sessions WHERE hash=token_hash AND expires_at>now() $$;
CREATE FUNCTION key_principal(token_hash text) RETURNS TABLE(owner_id uuid,id uuid) LANGUAGE sql SECURITY DEFINER SET search_path=public AS $$ SELECT owner_id,id FROM grants WHERE key_hash=token_hash AND revoked_at IS NULL $$;
REVOKE ALL ON FUNCTION session_owner(text),key_principal(text) FROM PUBLIC;
