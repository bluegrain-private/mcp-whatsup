REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO whatsup_api,whatsup_worker;
GRANT SELECT,INSERT,UPDATE,DELETE ON ALL TABLES IN SCHEMA public TO whatsup_api,whatsup_worker;
REVOKE ALL ON TABLE _sqlx_migrations FROM whatsup_api,whatsup_worker;
GRANT EXECUTE ON FUNCTION session_owner(text),key_principal(text) TO whatsup_api;
GRANT EXECUTE ON FUNCTION active_account_count() TO whatsup_api,whatsup_worker;
-- Entitlements are written by verified worker-trigger/admin billing paths only.
REVOKE INSERT,UPDATE,DELETE ON workspace_access FROM whatsup_api,whatsup_worker;
GRANT SELECT ON workspace_access TO whatsup_api,whatsup_worker;
-- Test checkout identifiers have no worker purpose and must survive API retries.
REVOKE ALL ON billing_workspaces FROM whatsup_worker;
REVOKE DELETE ON billing_workspaces FROM whatsup_api;
