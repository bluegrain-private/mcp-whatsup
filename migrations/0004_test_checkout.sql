-- Test-mode payment identifiers do not grant workspace entitlement.
CREATE TABLE billing_workspaces (
 owner_id uuid PRIMARY KEY REFERENCES users(id),
 customer_key uuid NOT NULL,
 customer_started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 customer_id text UNIQUE,
 checkout_key uuid,
 checkout_quantity integer CHECK(checkout_quantity BETWEEN 1 AND 3),
 checkout_parameters jsonb,
 checkout_started_at timestamptz,
 session_id text UNIQUE,
 subscription_id text UNIQUE,
 CHECK ((checkout_key IS NULL) = (checkout_quantity IS NULL)),
 CHECK ((checkout_key IS NULL) = (checkout_parameters IS NULL)),
 CHECK ((checkout_key IS NULL) = (checkout_started_at IS NULL))
);
ALTER TABLE billing_workspaces ENABLE ROW LEVEL SECURITY;
ALTER TABLE billing_workspaces FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON billing_workspaces
 USING(owner_id=nullif(current_setting('app.owner_id',true),'')::uuid);
