#![cfg_attr(docsrs, feature(doc_cfg))]

mod address_table_lookup_frame;
mod bytes;
mod instructions_frame;
mod message_frame;
mod message_header_frame;
pub mod message_view;
pub mod resolved_transaction_view;
pub mod result;
mod sanitize;
mod signature_frame;
mod static_account_keys_frame;
pub mod transaction_config_view;
mod transaction_frame;
pub mod transaction_version;
pub mod transaction_view;

/// Maximum number of accounts, static and loaded, in a sanitized transaction.
/// Account indexes are u8.
pub const MAX_ACCOUNTS_PER_TRANSACTION: usize = 256;
