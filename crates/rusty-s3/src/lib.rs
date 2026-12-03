//! S3 object storage for message bodies (docs/design-s3-per-tenant.md, step 2).
//!
//! * [`sigv4`]: AWS Signature Version 4, checked against the published test vector.
//! * [`http`]: a small HTTP/1.1 client over TCP or TLS: no redirects, no proxies, bounded headers and bodies, a deadline on every request, and a [`Connector`] seam through which
//!   the address policy for tenant-chosen endpoints is applied (step 3).
//! * [`client`]: the four calls S3 needs here (put, get, head and delete, list), with the failures sorted into the fixed categories of [`S3Fail`].
//! * [`store`]: [`S3BlobStore`], the `BlobStore` over one bucket and prefix.
#![forbid(unsafe_code)]

pub mod check_job;
pub mod client;
pub mod domain_backup;
pub mod domain_backup_run;
pub mod error;
pub mod host_certs;
pub mod http;
pub mod opener;
pub mod platform;
pub mod policy;
pub mod probe;
pub mod sigv4;
pub mod store;
pub mod upload;
mod time;
mod xml;

pub use check_job::{enqueue_storage_check, Prober, S3Prober, StorageCheckWorker, STORAGE_CHECK_JOB_KIND};
pub use domain_backup_run::{BackupClients, DomainBackupService};
pub use domain_backup::{BackupProber, DomainBackupCheckWorker, S3BackupProber};
pub use client::{Credentials, ListPage, ObjectMeta, S3Client, S3Config};
pub use error::S3Fail;
pub use host_certs::{put_host_cert, CombinedCertSource, DbCertSource, S3CertSource};
pub use http::{Connector, DirectConnector};
pub use opener::{S3StoreOpener, ACCESS_KEY_PURPOSE, OWNER_KIND, SECRET_KEY_PURPOSE};
pub use platform::{platform_client, platform_store};
pub use policy::PolicyConnector;
pub use store::S3BlobStore;
pub use upload::StreamUpload;
