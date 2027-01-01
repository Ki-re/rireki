//! The operations, one module per group.

use std::sync::LazyLock;

use dodai::op::{Operation, Registry};

use crate::store::Env;

pub mod applications;
pub mod attention;
pub mod claims;
pub mod documents;
pub mod files;
pub mod jobs;
pub mod listings;
pub mod past;
pub mod sending;

static REGISTRY: LazyLock<Registry<Env>> = LazyLock::new(|| {
    Registry::new(vec![
        Operation::of::<jobs::JobFind>(),
        Operation::of::<jobs::JobGet>(),
        Operation::of::<listings::ListingGet>(),
        Operation::of::<listings::ListingAdd>(),
        Operation::of::<listings::ListingMove>(),
        Operation::of::<past::Import>(),
        Operation::of::<jobs::JobUpdate>(),
        Operation::of::<jobs::JobMarkDistinct>(),
        Operation::of::<jobs::EmployerAliasSet>(),
        Operation::of::<claims::ApplicationBegin>(),
        Operation::of::<sending::ApplicationPrepare>(),
        Operation::of::<sending::ApplicationApprove>(),
        Operation::of::<sending::ApplicationSendStart>(),
        Operation::of::<sending::ApplicationResolve>(),
        Operation::of::<claims::ApplicationRelease>(),
        Operation::of::<past::ApplicationRecord>(),
        Operation::of::<sending::ApplicationOutcome>(),
        Operation::of::<applications::ApplicationList>(),
        Operation::of::<attention::AttentionList>(),
        Operation::of::<documents::DocumentAdd>(),
        Operation::of::<documents::DocumentGet>(),
        Operation::of::<documents::DocumentList>(),
        Operation::of::<documents::DocumentReviewAdd>(),
        Operation::of::<files::JobExport>(),
        Operation::of::<files::StoreBackup>(),
    ])
});

/// Every operation, with its schemas.
pub fn registry() -> &'static Registry<Env> {
    &REGISTRY
}
