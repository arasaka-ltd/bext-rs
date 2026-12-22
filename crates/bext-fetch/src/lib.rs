mod download;
mod github;
mod pypi;

pub use download::{DownloadOutcome, USER_AGENT, file_sha256_and_size};
pub use github::{DEFAULT_GITHUB_API_BASE, GitHubReleaseFetchOptions, fetch_github_release_wheels};
pub use pypi::{DEFAULT_PYPI_BASE, PyPiFetchOptions, PyPiPackageReq, fetch_pypi_wheels};
