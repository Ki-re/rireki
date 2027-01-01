PRAGMA application_id = 0x5249524B;  -- 'RIRK'

-- One opening. What its ads say stays on the listings; this is what was concluded.
CREATE TABLE jobs (
  id            TEXT PRIMARY KEY,
  employer      TEXT,
  basis         TEXT CHECK (basis IN ('stated', 'inferred')),
  employer_note TEXT NOT NULL DEFAULT '',
  skip_reason   TEXT,               -- the job is skipped when there is one
  created_at    TEXT NOT NULL,
  updated_at    TEXT NOT NULL,
  CHECK ((employer IS NULL) = (basis IS NULL))
) STRICT, WITHOUT ROWID;

-- One ad. Empty text means that the ad does not say it.
CREATE TABLE listings (
  seq          INTEGER PRIMARY KEY,
  id           TEXT NOT NULL UNIQUE,
  job_id       TEXT NOT NULL REFERENCES jobs (id),
  link_basis   TEXT CHECK (link_basis IN ('stated', 'inferred')),
  link_note    TEXT NOT NULL DEFAULT '',
  source       TEXT NOT NULL,
  external_id  TEXT,
  url          TEXT,
  url_key      TEXT,
  title        TEXT NOT NULL,
  title_key    TEXT NOT NULL,
  employer     TEXT NOT NULL DEFAULT '',
  advertiser   TEXT NOT NULL DEFAULT '',
  city         TEXT NOT NULL DEFAULT '',
  city_key     TEXT NOT NULL DEFAULT '',
  work_mode    TEXT CHECK (work_mode IN ('onsite', 'hybrid', 'remote')),
  pay_min      REAL,
  pay_max      REAL,
  pay_currency TEXT,
  pay_period   TEXT,
  posted_on    TEXT,
  closes_on    TEXT,
  first_seen   TEXT NOT NULL,
  last_seen    TEXT NOT NULL,
  description  TEXT NOT NULL DEFAULT '',
  CHECK (external_id IS NOT NULL OR url_key IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX listings_external ON listings (source, external_id)
  WHERE external_id IS NOT NULL;
CREATE INDEX listings_url ON listings (url_key) WHERE url_key IS NOT NULL;
CREATE INDEX listings_job ON listings (job_id);

-- A name that means another employer. Followed from name to name.
CREATE TABLE employer_aliases (
  alias_key    TEXT PRIMARY KEY,
  alias        TEXT NOT NULL,
  employer_key TEXT NOT NULL,
  employer     TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  CHECK (alias_key <> employer_key)
) STRICT, WITHOUT ROWID;

CREATE TABLE distinct_jobs (
  job_a      TEXT NOT NULL REFERENCES jobs (id),
  job_b      TEXT NOT NULL REFERENCES jobs (id),
  reason     TEXT NOT NULL,
  actor      TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (job_a, job_b),
  CHECK (job_a < job_b)
) STRICT, WITHOUT ROWID;

CREATE TABLE applications (
  seq            INTEGER PRIMARY KEY,
  id             TEXT NOT NULL UNIQUE,
  listing_id     TEXT NOT NULL REFERENCES listings (id),
  origin         TEXT NOT NULL CHECK (origin IN ('claim', 'past')),
  state          TEXT NOT NULL
                 CHECK (state IN ('claimed', 'unconfirmed', 'submitted', 'abandoned')),
  history_key    TEXT UNIQUE,
  happened_on    TEXT,               -- of a past one, when known
  reapply_reason TEXT,
  supersedes     TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(supersedes)),
  release_reason TEXT,
  note           TEXT NOT NULL DEFAULT '',
  actor          TEXT NOT NULL,
  created_at     TEXT NOT NULL,
  updated_at     TEXT NOT NULL,
  CHECK ((origin = 'past') = (history_key IS NOT NULL)),
  CHECK (origin = 'claim' OR state <> 'claimed')
) STRICT;
CREATE INDEX applications_listing ON applications (listing_id);
CREATE TRIGGER applications_no_delete BEFORE DELETE ON applications
BEGIN SELECT RAISE(ABORT, 'applications are kept'); END;

-- One claim or running send per job, whatever the operations checked.
CREATE VIEW active_claims AS
  SELECT a.id, l.job_id FROM applications a JOIN listings l ON l.id = a.listing_id
  WHERE a.origin = 'claim' AND a.state IN ('claimed', 'unconfirmed');
CREATE TRIGGER one_claim_insert AFTER INSERT ON applications
WHEN (SELECT count(*) FROM active_claims
      WHERE job_id = (SELECT job_id FROM listings WHERE id = NEW.listing_id)) > 1
BEGIN SELECT RAISE(ABORT, 'the job has a claim'); END;
CREATE TRIGGER one_claim_update AFTER UPDATE OF state, listing_id ON applications
WHEN (SELECT count(*) FROM active_claims
      WHERE job_id = (SELECT job_id FROM listings WHERE id = NEW.listing_id)) > 1
BEGIN SELECT RAISE(ABORT, 'the job has a claim'); END;
CREATE TRIGGER one_claim_move AFTER UPDATE OF job_id ON listings
WHEN (SELECT count(*) FROM active_claims WHERE job_id = NEW.job_id) > 1
BEGIN SELECT RAISE(ABORT, 'the job has a claim'); END;

-- What would be sent. The latest one of an application counts.
CREATE TABLE preparations (
  seq            INTEGER PRIMARY KEY,
  id             TEXT NOT NULL UNIQUE,
  application_id TEXT NOT NULL REFERENCES applications (id),
  payload        TEXT NOT NULL CHECK (json_valid(payload)),
  actor          TEXT NOT NULL,
  created_at     TEXT NOT NULL
) STRICT;
CREATE INDEX preparations_application ON preparations (application_id);

CREATE TABLE approvals (
  seq            INTEGER PRIMARY KEY,
  id             TEXT NOT NULL UNIQUE,
  preparation_id TEXT NOT NULL REFERENCES preparations (id),
  approved_by    TEXT NOT NULL,
  quote          TEXT NOT NULL,
  actor          TEXT NOT NULL,
  created_at     TEXT NOT NULL
) STRICT;
CREATE INDEX approvals_preparation ON approvals (preparation_id);

-- One send. A preparation is used up by the one attempt that has it.
CREATE TABLE attempts (
  seq             INTEGER PRIMARY KEY,
  id              TEXT NOT NULL UNIQUE,
  application_id  TEXT NOT NULL REFERENCES applications (id),
  preparation_id  TEXT UNIQUE REFERENCES preparations (id),
  approval_id     TEXT REFERENCES approvals (id),
  actor           TEXT NOT NULL,
  started_at      TEXT NOT NULL,
  result          TEXT CHECK (result IN ('submitted', 'not_submitted')),
  evidence        TEXT NOT NULL DEFAULT '',
  confirmed_by    TEXT,
  confirmed_quote TEXT,
  resolved_by     TEXT,
  resolved_at     TEXT,
  CHECK ((preparation_id IS NULL) = (approval_id IS NULL)),
  CHECK ((result IS NULL) = (resolved_at IS NULL)),
  CHECK (result IS NOT 'not_submitted' OR (confirmed_by <> '' AND confirmed_quote <> ''))
) STRICT;
CREATE INDEX attempts_application ON attempts (application_id);
CREATE TRIGGER attempts_no_delete BEFORE DELETE ON attempts
BEGIN SELECT RAISE(ABORT, 'attempts are kept'); END;

CREATE TABLE outcomes (
  seq            INTEGER PRIMARY KEY,
  application_id TEXT NOT NULL REFERENCES applications (id),
  result         TEXT NOT NULL,
  on_date        TEXT,
  note           TEXT NOT NULL DEFAULT '',
  actor          TEXT NOT NULL,
  created_at     TEXT NOT NULL
) STRICT;
CREATE INDEX outcomes_application ON outcomes (application_id);

CREATE TABLE documents (
  seq          INTEGER PRIMARY KEY,
  id           TEXT NOT NULL UNIQUE,
  kind         TEXT NOT NULL CHECK (kind IN ('cv', 'cover_letter', 'facts')),
  format       TEXT NOT NULL CHECK (format IN ('latex', 'markdown', 'text')),
  name         TEXT NOT NULL,
  version      INTEGER NOT NULL,
  job_id       TEXT REFERENCES jobs (id),       -- a master has none
  base_id      TEXT REFERENCES documents (id),
  slots        TEXT CHECK (json_valid(slots)),
  blocks       TEXT CHECK (json_valid(blocks)),
  confirmed_by TEXT,
  quote        TEXT,
  sha256       TEXT NOT NULL,
  actor        TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  source       TEXT NOT NULL,
  CHECK (job_id IS NOT NULL OR (confirmed_by <> '' AND quote <> '')),
  CHECK (job_id IS NULL OR base_id IS NOT NULL OR format <> 'latex')
) STRICT;
CREATE UNIQUE INDEX documents_version ON documents (coalesce(job_id, ''), kind, name, version);
CREATE TRIGGER documents_no_update BEFORE UPDATE ON documents
BEGIN SELECT RAISE(ABORT, 'a document version never changes'); END;
CREATE TRIGGER documents_no_delete BEFORE DELETE ON documents
BEGIN SELECT RAISE(ABORT, 'documents are kept'); END;

CREATE TABLE reviews (
  seq         INTEGER PRIMARY KEY,
  id          TEXT NOT NULL UNIQUE,
  document_id TEXT NOT NULL REFERENCES documents (id),
  reviewer    TEXT NOT NULL,
  verdict     TEXT NOT NULL CHECK (verdict IN ('pass', 'changes')),
  findings    TEXT NOT NULL DEFAULT '',
  actor       TEXT NOT NULL,
  created_at  TEXT NOT NULL
) STRICT;
CREATE INDEX reviews_document ON reviews (document_id);

-- Who changed what. Rows are only added.
CREATE TABLE events (
  seq            INTEGER PRIMARY KEY,
  at             TEXT NOT NULL,
  actor          TEXT NOT NULL,
  kind           TEXT NOT NULL,
  job_id         TEXT,
  listing_id     TEXT,
  application_id TEXT,
  detail         TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(detail))
) STRICT;
CREATE INDEX events_job ON events (job_id) WHERE job_id IS NOT NULL;
CREATE TRIGGER events_no_update BEFORE UPDATE ON events
BEGIN SELECT RAISE(ABORT, 'events are kept'); END;
CREATE TRIGGER events_no_delete BEFORE DELETE ON events
BEGIN SELECT RAISE(ABORT, 'events are kept'); END;

CREATE TABLE idempotency (
  op           TEXT NOT NULL,
  key          TEXT NOT NULL,
  request_hash TEXT NOT NULL,
  response     TEXT NOT NULL CHECK (json_valid(response)),
  created_at   TEXT NOT NULL,
  PRIMARY KEY (op, key)
) STRICT, WITHOUT ROWID;
