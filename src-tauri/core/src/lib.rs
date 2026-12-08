mod agents;
mod backend;
mod session_catalog;
mod session_watch;
mod usage;

pub const SUPPORTED_POSIX_SHELLS: &[&str] = &["bash", "zsh", "ksh", "sh", "dash"];

pub use agents::deletion::EmptySessionTarget;
pub use agents::profiles::recover_pending_config_transactions;
pub use agents::profiles::workspace::ChangeKind;
pub use agents::search::SessionRef;
pub use agents::{data_directory, shell_quote};
pub use backend::{protocol, Backend, EventSink};
pub use usage::events::{CleanupQuery, EventQuery};
pub use usage::service::{check_login_service, ensure_login_service};
pub use usage::summary::SummaryQuery;

pub mod pricing {
    pub use crate::usage::pricing::{
        delete_custom_price, export_sync_payload, init_remote, refresh_if_stale,
        refresh_reference_prices, search_reference_prices, set_custom_price, synced_digest,
        CustomPriceInput, PricingCatalogStatus, PricingSyncPayload, ReferenceSearchItem,
    };
}

pub fn run_usage_collector_if_requested() -> Option<i32> {
    usage::collector::run_if_requested()
}
