-- A trial belongs to the workspace identity, not a device or browser. Relinking
-- and deleting workspace content must never create another free week.
CREATE TABLE workspace_access (
 owner_id uuid PRIMARY KEY REFERENCES users(id),
 trial_started_at timestamptz,
 paid_until timestamptz
);
ALTER TABLE workspace_access ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspace_access FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON workspace_access USING(owner_id=nullif(current_setting('app.owner_id',true),'')::uuid);

-- Existing successfully linked workspaces receive a full week on upgrade.
INSERT INTO workspace_access(owner_id,trial_started_at)
 SELECT u.id,CASE WHEN EXISTS(SELECT 1 FROM accounts a WHERE a.owner_id=u.id AND (a.phone IS NOT NULL OR a.state='connected')) THEN now() END FROM users u;
CREATE FUNCTION initialize_workspace_access() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
BEGIN
 INSERT INTO public.workspace_access(owner_id) VALUES(NEW.id) ON CONFLICT DO NOTHING;
 RETURN NEW;
END $$;
CREATE TRIGGER user_workspace_access AFTER INSERT ON users FOR EACH ROW EXECUTE FUNCTION initialize_workspace_access();
CREATE FUNCTION start_workspace_trial() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
BEGIN
 IF NEW.state='connected' AND NEW.desired_state='active' AND NEW.phone=NEW.expected_phone THEN
  UPDATE public.workspace_access SET trial_started_at=clock_timestamp() WHERE owner_id=NEW.owner_id AND trial_started_at IS NULL;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER account_workspace_trial AFTER INSERT OR UPDATE OF state,phone ON accounts FOR EACH ROW EXECUTE FUNCTION start_workspace_trial();
REVOKE ALL ON FUNCTION initialize_workspace_access(),start_workspace_trial() FROM PUBLIC;
