ALTER TABLE outbox ADD COLUMN request_fingerprint bytea;
ALTER TABLE outbox ADD COLUMN queue_expires_at timestamptz;
UPDATE outbox SET queue_expires_at=created_at+interval '24 hours';
ALTER TABLE outbox ALTER COLUMN queue_expires_at SET DEFAULT now()+interval '24 hours';
ALTER TABLE outbox ALTER COLUMN queue_expires_at SET NOT NULL;
CREATE INDEX outbox_expiry ON outbox(queue_expires_at) WHERE state='queued';
-- Only aggregate capacity is visible across forced tenant policies. The lock remains
-- held until the caller commits its account insert.
CREATE FUNCTION active_account_count() RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
BEGIN
 PERFORM pg_advisory_xact_lock(743892101);
 RETURN (SELECT count(*) FROM public.accounts WHERE desired_state='active');
END $$;
REVOKE ALL ON FUNCTION active_account_count() FROM PUBLIC;
-- Coalesce legacy control requests before enforcing uniqueness.
UPDATE jobs SET state='completed',result='{"coalesced":true}',updated_at=now() WHERE id IN (
 SELECT id FROM (SELECT id,row_number() OVER(PARTITION BY account_id ORDER BY created_at,id) n FROM jobs WHERE kind='reconnect' AND state IN ('queued','running')) q WHERE n>1
);
CREATE UNIQUE INDEX jobs_reconnect_pending ON jobs(account_id) WHERE kind='reconnect' AND state IN ('queued','running');
