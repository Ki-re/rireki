//! Every job with its ads and applications, in memory, to find, compare and refuse.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use dodai::time::Timestamp;
use dodai::{Json, Result};

use crate::model::{
    ApplicationBrief, ApplicationId, ApplicationState, Basis, Candidate, Day, JobId, JobStatus,
    JobSummary, ListingBrief, ListingId, Origin, Outcome, Pay,
};
use crate::normalize::{employer_key, fold, page, similar, title_words};
use crate::store::Tx;

/// An ad without its description.
#[derive(Debug, Clone)]
pub struct Ad {
    pub id: ListingId,
    pub job: JobId,
    pub source: String,
    pub external_id: Option<String>,
    pub url: Option<String>,
    pub url_key: Option<String>,
    pub title: String,
    pub title_key: String,
    pub employer: String,
    pub advertiser: String,
    pub city: String,
    pub city_key: String,
    pub pay: Option<Pay>,
    title_words: BTreeSet<String>,
    advertiser_key: String,
}

/// An application with what decides whether it stands in the way of another one.
#[derive(Debug, Clone)]
pub struct Sent {
    pub id: ApplicationId,
    pub job: JobId,
    /// The ad it was made through.
    pub listing: ListingId,
    pub origin: Origin,
    pub state: ApplicationState,
    pub brief: ApplicationBrief,
    /// The day it was sent, when it was sent and the day is known.
    pub sent_on: Option<Day>,
}

impl Sent {
    /// Whether it ended, so that the user may want to try again.
    pub fn is_over(&self) -> bool {
        self.state == ApplicationState::Submitted
            && self.brief.result.is_some_and(Outcome::is_final)
    }

    /// Whether its session may still click.
    pub fn is_running(&self) -> bool {
        self.origin == Origin::Claim && self.state == ApplicationState::Unconfirmed
    }

    /// Whether an agent holds it and has not sent it.
    pub fn is_claim(&self) -> bool {
        self.state == ApplicationState::Claimed
    }
}

#[derive(Debug, Default)]
struct Job {
    employer: Option<(String, Basis)>,
    is_skipped: bool,
    ads: Vec<usize>,
    /// The applications that were not given up.
    sent: Vec<Sent>,
}

// ponytail: reads every row for each call. Fine for thousands of ads; index the rules in SQL when
// a call takes noticeable time.
/// The whole store without long texts.
#[derive(Debug)]
pub struct Board {
    ads: Vec<Ad>,
    /// Jobs in the order they were made, because ids rise.
    jobs: BTreeMap<JobId, Job>,
    aliases: HashMap<String, String>,
    distinct: HashSet<(JobId, JobId)>,
}

impl Board {
    /// Reads the store.
    pub fn load(tx: &Tx<'_>) -> Result<Self> {
        let mut jobs = BTreeMap::new();
        let mut query = tx
            .conn()
            .prepare_cached("SELECT id, employer, basis, skip_reason IS NOT NULL FROM jobs")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let (employer, basis): (Option<String>, Option<Basis>) = (row.get(1)?, row.get(2)?);
            let job = Job {
                employer: employer.zip(basis),
                is_skipped: row.get(3)?,
                ..Job::default()
            };
            jobs.insert(row.get(0)?, job);
        }

        let mut board = Self {
            ads: Vec::new(),
            jobs,
            aliases: HashMap::new(),
            distinct: HashSet::new(),
        };
        let mut query = tx.conn().prepare_cached(
            "SELECT id, job_id, source, external_id, url, url_key, title, title_key, employer,
               advertiser, city, city_key, pay_min, pay_max, pay_currency, pay_period
             FROM listings ORDER BY seq",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let currency: Option<String> = row.get(14)?;
            let pay = match currency.zip(row.get(15)?) {
                Some((currency, period)) => Some(Pay {
                    min: row.get(12)?,
                    max: row.get(13)?,
                    currency,
                    period,
                }),
                None => None,
            };
            let (title, advertiser): (String, String) = (row.get(6)?, row.get(9)?);
            board.add(Ad {
                id: row.get(0)?,
                job: row.get(1)?,
                source: row.get(2)?,
                external_id: row.get(3)?,
                url: row.get(4)?,
                url_key: row.get(5)?,
                title_words: title_words(&title),
                title,
                title_key: row.get(7)?,
                employer: row.get(8)?,
                advertiser_key: employer_key(&advertiser),
                advertiser,
                city: row.get(10)?,
                city_key: row.get(11)?,
                pay,
            });
        }

        let mut query = tx
            .conn()
            .prepare_cached("SELECT alias_key, employer_key FROM employer_aliases")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            board.aliases.insert(row.get(0)?, row.get(1)?);
        }
        let mut query = tx
            .conn()
            .prepare_cached("SELECT job_a, job_b FROM distinct_jobs")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            board.distinct.insert((row.get(0)?, row.get(1)?));
        }
        board.load_applications(tx)?;
        Ok(board)
    }

    fn load_applications(&mut self, tx: &Tx<'_>) -> Result<()> {
        let mut query = tx.conn().prepare_cached(
            "SELECT a.id, l.job_id, a.origin, a.state, a.actor, a.happened_on, a.created_at,
               (SELECT max(t.started_at) FROM attempts t
                WHERE t.application_id = a.id AND t.preparation_id IS NOT NULL
                  AND t.result IS NOT 'not_submitted'),
               (SELECT o.result FROM outcomes o WHERE o.application_id = a.id
                ORDER BY o.seq DESC LIMIT 1),
               (SELECT json_group_array(t.id) FROM attempts t
                WHERE t.application_id = a.id AND t.result IS NULL),
               a.listing_id
             FROM applications a JOIN listings l ON l.id = a.listing_id
             WHERE a.state <> 'abandoned' ORDER BY a.seq",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let (id, job, state) = (row.get(0)?, row.get(1)?, row.get(3)?);
            let created: Timestamp = row.get(6)?;
            let started: Option<Timestamp> = row.get(7)?;
            let known: Option<Day> = row.get(5)?;
            let known = known.or(started.map(Day::of));
            let Json(attempts) = row.get(9)?;
            let sent = Sent {
                id,
                job,
                listing: row.get(10)?,
                origin: row.get(2)?,
                state,
                brief: ApplicationBrief {
                    application_id: id,
                    state,
                    result: row.get(8)?,
                    date: known.unwrap_or(Day::of(created)),
                    actor: row.get(4)?,
                    unconfirmed_attempt_ids: attempts,
                },
                sent_on: known.filter(|_| state == ApplicationState::Submitted),
            };
            if let Some(job) = self.jobs.get_mut(&job) {
                job.sent.push(sent);
            }
        }
        Ok(())
    }

    fn add(&mut self, ad: Ad) {
        self.jobs
            .entry(ad.job)
            .or_default()
            .ads
            .push(self.ads.len());
        self.ads.push(ad);
    }

    /// The ads of a job, oldest first.
    pub fn ads(&self, job: JobId) -> impl Iterator<Item = &Ad> {
        let ads = self.jobs.get(&job).map(|job| job.ads.as_slice());
        ads.unwrap_or_default()
            .iter()
            .filter_map(|index| self.ads.get(*index))
    }

    /// The applications of a job that were not given up, oldest first.
    pub fn sent(&self, job: JobId) -> &[Sent] {
        self.jobs.get(&job).map_or(&[], |job| job.sent.as_slice())
    }

    /// Whether the user does not want the job.
    pub fn is_skipped(&self, job: JobId) -> bool {
        self.jobs.get(&job).is_some_and(|job| job.is_skipped)
    }

    /// What is going on with a job.
    pub fn status(&self, job: JobId) -> JobStatus {
        let has = |state| self.sent(job).iter().any(|sent| sent.state == state);
        if has(ApplicationState::Unconfirmed) {
            JobStatus::Unconfirmed
        } else if has(ApplicationState::Claimed) {
            JobStatus::Claimed
        } else if has(ApplicationState::Submitted) {
            JobStatus::Submitted
        } else if self.is_skipped(job) {
            JobStatus::Skipped
        } else {
            JobStatus::Open
        }
    }

    /// Who hires: what was concluded about the job, else what its first ad with a name says.
    pub fn employer(&self, job: JobId) -> Option<(String, Basis)> {
        let concluded = self.jobs.get(&job).and_then(|job| job.employer.clone());
        concluded.or_else(|| {
            self.ads(job)
                .find(|ad| !ad.employer.is_empty())
                .map(|ad| (ad.employer.clone(), Basis::Stated))
        })
    }

    /// The key of an employer, with its other names followed to one.
    pub fn canonical(&self, name: &str) -> String {
        let mut key = employer_key(name);
        // No name leads back to itself; the bound holds even if the store was changed by hand.
        for _ in 0..self.aliases.len() {
            match self.aliases.get(&key) {
                Some(next) => key.clone_from(next),
                None => break,
            }
        }
        key
    }

    /// Every name that the job or one of its ads gives to the employer, as keys.
    fn employers(&self, job: JobId) -> BTreeSet<String> {
        let concluded = self.jobs.get(&job).and_then(|job| job.employer.as_ref());
        concluded
            .map(|(name, _)| name)
            .into_iter()
            .chain(self.ads(job).map(|ad| &ad.employer))
            .map(|name| self.canonical(name))
            .filter(|key| !key.is_empty())
            .collect()
    }

    /// Whether the user said that these are two jobs.
    pub fn are_distinct(&self, a: JobId, b: JobId) -> bool {
        self.distinct.contains(&(a.min(b), a.max(b)))
    }

    /// The jobs that may be the same as this one. Computed, so never out of date.
    pub fn candidates(&self, job: JobId) -> Vec<Candidate> {
        let own = self.employers(job);
        self.jobs
            .keys()
            .filter(|other| **other != job && !self.are_distinct(job, **other))
            .filter_map(|&other| {
                let rules = self.rules(job, &own, other);
                (!rules.is_empty()).then(|| Candidate {
                    job_id: other,
                    rules: rules.into_iter().map(str::to_owned).collect(),
                    status: self.status(other),
                })
            })
            .collect()
    }

    /// Each application with every ad through which it stops another one, where one of these jobs
    /// has the application or the ad.
    pub fn stops(
        &self,
        jobs: &BTreeSet<JobId>,
    ) -> BTreeMap<(ApplicationId, ListingId), (&Sent, JobId)> {
        let mut stops = BTreeMap::new();
        for &job in jobs {
            let candidates = self.candidates(job);
            // The rules say the same of two jobs in either order.
            let both_ways = candidates
                .iter()
                .flat_map(|other| [(job, other.job_id), (other.job_id, job)]);
            for (applied, stopped) in std::iter::once((job, job)).chain(both_ways) {
                for sent in self.sent(applied) {
                    for ad in self.ads(stopped) {
                        stops.insert((sent.id, ad.id), (sent, stopped));
                    }
                }
            }
        }
        stops
    }

    /// The jobs whose employer goes by other names there.
    pub fn renamed(&self, other: &Self) -> BTreeSet<JobId> {
        let is_renamed = |job: &JobId| self.employers(*job) != other.employers(*job);
        self.jobs.keys().copied().filter(is_renamed).collect()
    }

    /// Whether an ad or a source says who hires. A guess does not count: a wrong one would hide
    /// every ad that comes later.
    fn is_employer_stated(&self, job: JobId) -> bool {
        let concluded = self.jobs.get(&job).and_then(|job| job.employer.as_ref());
        concluded.is_some_and(|(_, basis)| *basis == Basis::Stated)
            || self
                .ads(job)
                .any(|ad| !employer_key(&ad.employer).is_empty())
    }

    fn rules(&self, job: JobId, own: &BTreeSet<String>, other: JobId) -> BTreeSet<&'static str> {
        let theirs = self.employers(other);
        let is_hidden = !self.is_employer_stated(job) || !self.is_employer_stated(other);
        let is_same_employer = !own.is_disjoint(&theirs);
        let mut rules = BTreeSet::new();
        for a in self.ads(job) {
            for b in self.ads(other) {
                let same_title = (!a.title_key.is_empty() && a.title_key == b.title_key)
                    || (!a.title_words.is_empty() && a.title_words == b.title_words);
                let is_similar = same_title || similar(&a.title_words, &b.title_words);
                let same_pay = a.pay.is_some() && a.pay == b.pay;
                let same_place =
                    a.city_key.is_empty() || b.city_key.is_empty() || a.city_key == b.city_key;
                let same_advertiser =
                    !a.advertiser_key.is_empty() && a.advertiser_key == b.advertiser_key;
                for (rule, is_met) in [
                    ("same_url", a.page().is_some() && a.page() == b.page()),
                    ("employer_title", is_same_employer && is_similar),
                    (
                        "pay_title",
                        is_hidden && same_pay && same_place && is_similar,
                    ),
                    (
                        "advertiser_pay",
                        is_hidden && same_advertiser && same_pay && same_place,
                    ),
                    (
                        "advertiser_title",
                        is_hidden
                            && same_advertiser
                            && same_place
                            && is_similar
                            && (a.pay.is_none() || b.pay.is_none()),
                    ),
                    // A city says less than a recruiter or a pay, so the title has to be the same.
                    (
                        "city_title",
                        is_hidden
                            && !a.city_key.is_empty()
                            && a.city_key == b.city_key
                            && same_title
                            && (a.pay.is_none() || b.pay.is_none()),
                    ),
                ] {
                    if is_met {
                        rules.insert(rule);
                    }
                }
            }
        }
        rules
    }

    /// The applications at the same employer, other than those of this job.
    pub fn at_same_employer(&self, job: JobId) -> Vec<&Sent> {
        let own = self.employers(job);
        self.jobs
            .iter()
            .filter(|(other, other_job)| **other != job && !other_job.sent.is_empty())
            .filter(|(other, _)| !own.is_disjoint(&self.employers(**other)))
            .flat_map(|(_, job)| &job.sent)
            .collect()
    }

    /// The job in a list.
    pub fn summary(&self, job: JobId) -> JobSummary {
        let (employer, employer_basis) = self.employer(job).unzip();
        JobSummary {
            job_id: job,
            title: self
                .ads(job)
                .next()
                .map(|ad| ad.title.clone())
                .unwrap_or_default(),
            employer,
            employer_basis,
            status: self.status(job),
            listings: self.ads(job).map(Ad::brief).collect(),
            applications: self.sent(job).iter().map(|s| s.brief.clone()).collect(),
        }
    }

    /// Every job, newest first.
    pub fn jobs(&self) -> impl Iterator<Item = JobId> {
        self.jobs.keys().rev().copied()
    }

    /// What a search by words looks at.
    pub fn haystack(&self, job: JobId) -> String {
        let mut text = String::new();
        if let Some((employer, _)) = self.employer(job) {
            text += &fold(&employer);
        }
        for ad in self.ads(job) {
            for part in [&ad.title, &ad.employer, &ad.advertiser, &ad.city] {
                text.push('\n');
                text += &fold(part);
            }
        }
        text
    }

    /// Whether the job is at this employer, by any of its names.
    pub fn is_at(&self, job: JobId, employer: &str) -> bool {
        self.employers(job).contains(&self.canonical(employer))
    }
}

impl Ad {
    /// The page it is on.
    pub fn page(&self) -> Option<&str> {
        self.url_key.as_deref().map(page)
    }

    /// The ad in a list.
    pub fn brief(&self) -> ListingBrief {
        ListingBrief {
            listing_id: self.id,
            source: self.source.clone(),
            url: self.url.clone(),
            city: self.city.clone(),
            advertiser: self.advertiser.clone(),
        }
    }
}
