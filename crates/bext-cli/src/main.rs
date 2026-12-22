use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bext_core::{
    BuildOptions, MessageData, MessageKind, MessageLogger, MessageSink,
    SUPPORTED_BLENDER_PLATFORMS, ServerGenerateOptions, SyncWheelsOptions, ValidTagsSource,
    ValidateOptions, build_package, current_blender_platform, read_manifest_platforms,
    server_generate, sync_manifest_wheels, validate_package,
};
use bext_fetch::{
    DEFAULT_GITHUB_API_BASE, DEFAULT_PYPI_BASE, GitHubReleaseFetchOptions, PyPiFetchOptions,
    PyPiPackageReq, fetch_github_release_wheels, fetch_pypi_wheels,
};
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Clone, Copy, ValueEnum)]
#[value(rename_all = "UPPER")]
enum OutputType {
    /// Plain text (default).
    #[value(name = "TEXT")]
    Text,
    /// Newline-delimited JSON arrays `[type, data]`.
    #[value(name = "JSON")]
    Json,
    /// NUL-delimited JSON arrays `[type, data]`.
    #[value(name = "JSON_0")]
    Json0,
}

#[derive(Debug, Parser)]
#[command(
    name = "bext",
    version,
    about = "Standalone Blender Extension offline validator, split-platform builder, wheel fetcher, and repository index generator"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Validate a package source directory or built `.zip` archive.
    Validate {
        /// Package source directory or archive path (defaults to current directory).
        #[arg(default_value = ".")]
        source_path: PathBuf,

        /// Custom valid tags file (`.json` or `.py`). Pass `""` to disable tag validation.
        #[arg(long = "valid-tags", value_name = "VALID_TAGS_JSON")]
        valid_tags: Option<String>,

        /// Output format: TEXT (default), JSON, or JSON_0.
        #[arg(long = "output-type", value_enum, default_value_t = OutputType::Text)]
        output_type: OutputType,
    },

    /// Build an extension package (or per-platform split packages).
    Build {
        /// Source directory containing `blender_manifest.toml`.
        #[arg(long = "source-dir", default_value = ".")]
        source_dir: PathBuf,

        /// Output directory for built `.zip` package(s).
        #[arg(long = "output-dir", default_value = ".")]
        output_dir: PathBuf,

        /// Explicit output `.zip` filepath (cannot be combined with non-default `--output-dir`).
        #[arg(long = "output-filepath")]
        output_filepath: Option<PathBuf>,

        /// Custom valid tags file (`.json` or `.py`). Pass `""` to disable tag validation.
        #[arg(long = "valid-tags", value_name = "VALID_TAGS_JSON")]
        valid_tags: Option<String>,

        /// Build a separate `.zip` package for each declared platform.
        #[arg(long = "split-platforms")]
        split_platforms: bool,

        /// Include verbose per-file `add:` output.
        #[arg(long = "verbose")]
        verbose: bool,

        /// Output format: TEXT (default), JSON, or JSON_0.
        #[arg(long = "output-type", value_enum, default_value_t = OutputType::Text)]
        output_type: OutputType,
    },

    /// Generate a static extension repository listing (`index.json` and optional `index.html`).
    #[command(name = "server-generate")]
    ServerGenerate {
        /// Local repository directory containing built `.zip` packages.
        #[arg(long = "repo-dir")]
        repo_dir: PathBuf,

        /// Optional repository configuration TOML (defaults to `<repo-dir>/blender_repo.toml`).
        #[arg(long = "repo-config")]
        repo_config: Option<PathBuf>,

        /// Also generate a browsable `index.html`.
        #[arg(long = "html")]
        html: bool,

        /// Optional HTML template file containing `${body}` and `${date}` placeholders.
        #[arg(long = "html-template")]
        html_template: Option<PathBuf>,

        /// Output format: TEXT (default), JSON, or JSON_0.
        #[arg(long = "output-type", value_enum, default_value_t = OutputType::Text)]
        output_type: OutputType,
    },

    /// Synchronize `wheels = [...]` in `blender_manifest.toml` with `*.whl` files on disk.
    #[command(name = "sync-wheels")]
    SyncWheels {
        /// Path to `blender_manifest.toml`.
        #[arg(long = "manifest", default_value = "blender_manifest.toml")]
        manifest: PathBuf,

        /// Directory containing `.whl` files.
        #[arg(long = "wheels-dir", default_value = "wheels")]
        wheels_dir: PathBuf,

        /// Output format: TEXT (default), JSON, or JSON_0.
        #[arg(long = "output-type", value_enum, default_value_t = OutputType::Text)]
        output_type: OutputType,
    },

    /// Fetch platform-matched wheels from GitHub Releases and/or PyPI into `wheels/`.
    #[command(name = "fetch-wheels")]
    FetchWheels {
        /// GitHub repository (`owner/repo`) hosting prebuilt wheel release assets.
        #[arg(long = "github-repo")]
        github_repo: Option<String>,

        /// GitHub release selector: `latest`, `prerelease`, `tag-prefix:<prefix>`, or exact tag (e.g. `ci-latest`).
        #[arg(long = "release", default_value = "latest")]
        release: String,

        /// Optional fallback release tag if `--release` returns 404 (e.g. `ci-latest`).
        #[arg(long = "fallback-release")]
        fallback_release: Option<String>,

        /// Required wheel distribution name(s) for GitHub releases (repeatable or comma-separated).
        #[arg(long = "dist", value_delimiter = ',')]
        dists: Vec<String>,

        /// PyPI package specifier(s) (`pkg` or `pkg==version`, repeatable or comma-separated).
        #[arg(long = "pypi", value_delimiter = ',')]
        pypi_packages: Vec<String>,

        /// Target platforms: `manifest`, `all`, `current`, or comma-separated Blender platform IDs.
        #[arg(long = "platforms", default_value = "manifest")]
        platforms: String,

        /// Optional Python version filter for wheel tags (e.g. `3.11`, `3.13`).
        #[arg(long = "python-version")]
        python_version: Option<String>,

        /// Output directory for downloaded `.whl` files.
        #[arg(long = "out-dir", short = 'o', default_value = "wheels")]
        out_dir: PathBuf,

        /// Clean existing matching `.whl` files in `--out-dir` before downloading.
        #[arg(long = "clean")]
        clean: bool,

        /// Path to `blender_manifest.toml` (used by `--platforms=manifest` and `--sync-manifest`).
        #[arg(long = "manifest", default_value = "blender_manifest.toml")]
        manifest: PathBuf,

        /// Automatically synchronize `wheels = [...]` in `--manifest` after downloading.
        #[arg(long = "sync-manifest")]
        sync_manifest: bool,

        /// GitHub bearer token (defaults to `GITHUB_TOKEN` or `GH_TOKEN` env var).
        #[arg(long = "token")]
        token: Option<String>,

        /// Override GitHub API base URL (defaults to `https://api.github.com`).
        #[arg(long = "github-api-base", default_value = DEFAULT_GITHUB_API_BASE)]
        github_api_base: String,

        /// Override PyPI base URL (defaults to `https://pypi.org`).
        #[arg(long = "pypi-index-base", default_value = DEFAULT_PYPI_BASE)]
        pypi_index_base: String,

        /// Output format: TEXT (default), JSON, or JSON_0.
        #[arg(long = "output-type", value_enum, default_value_t = OutputType::Text)]
        output_type: OutputType,
    },
}

struct StdoutSink {
    output_type: OutputType,
    stdout: io::Stdout,
}

impl StdoutSink {
    fn new(output_type: OutputType) -> Self {
        Self {
            output_type,
            stdout: io::stdout(),
        }
    }
}

impl MessageSink for StdoutSink {
    fn emit(&mut self, kind: MessageKind, data: MessageData) -> bool {
        let mut out = self.stdout.lock();
        let write_res = match self.output_type {
            OutputType::Text => {
                let text = match data {
                    MessageData::Text(s) => s,
                    MessageData::Progress {
                        text,
                        unit,
                        progress,
                        progress_range,
                    } => format!("{text}, {unit}, {progress}, {progress_range}"),
                };
                if kind == MessageKind::Status {
                    writeln!(out, "{text}")
                } else {
                    writeln!(out, "{}: {text}", kind.as_str())
                }
            }
            OutputType::Json | OutputType::Json0 => {
                let payload = match data {
                    MessageData::Text(s) => serde_json::json!([kind.as_str(), s]),
                    MessageData::Progress {
                        text,
                        unit,
                        progress,
                        progress_range,
                    } => serde_json::json!([kind.as_str(), [text, unit, progress, progress_range]]),
                };
                let delim: &[u8] = match self.output_type {
                    OutputType::Json => b"\n",
                    OutputType::Json0 => b"\0",
                    OutputType::Text => unreachable!(),
                };
                serde_json::to_writer(&mut out, &payload)
                    .map_err(io::Error::other)
                    .and_then(|()| out.write_all(delim))
                    .and_then(|()| out.flush())
            }
        };

        write_res.is_err()
    }
}

fn resolve_target_platforms(spec: &str, manifest_path: &Path) -> Result<Vec<String>, String> {
    let trimmed = spec.trim();
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok(SUPPORTED_BLENDER_PLATFORMS
            .iter()
            .map(|s| (*s).to_string())
            .collect());
    }
    if trimmed.eq_ignore_ascii_case("current") {
        let cur = current_blender_platform()
            .ok_or_else(|| "unable to detect current Blender platform".to_string())?;
        return Ok(vec![cur.to_string()]);
    }
    if trimmed.eq_ignore_ascii_case("manifest") {
        if manifest_path.is_file() {
            let from_manifest = read_manifest_platforms(manifest_path)?;
            if !from_manifest.is_empty() {
                return Ok(from_manifest);
            }
        }
        return Ok(SUPPORTED_BLENDER_PLATFORMS
            .iter()
            .map(|s| (*s).to_string())
            .collect());
    }

    let list: Vec<String> = trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if list.is_empty() {
        return Err("empty `--platforms` value".to_string());
    }
    Ok(list)
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let ok = match cli.command {
        Commands::Validate {
            source_path,
            valid_tags,
            output_type,
        } => {
            let mut sink = StdoutSink::new(output_type);
            let mut msglog = MessageLogger::new(&mut sink);
            validate_package(
                &mut msglog,
                &ValidateOptions {
                    source_path,
                    valid_tags: ValidTagsSource::from_cli_opt(valid_tags),
                },
            )
        }
        Commands::Build {
            source_dir,
            output_dir,
            output_filepath,
            valid_tags,
            split_platforms,
            verbose,
            output_type,
        } => {
            let mut sink = StdoutSink::new(output_type);
            let mut msglog = MessageLogger::new(&mut sink);
            build_package(
                &mut msglog,
                &BuildOptions {
                    source_dir,
                    output_dir,
                    output_filepath: output_filepath.filter(|p| !p.as_os_str().is_empty()),
                    split_platforms,
                    valid_tags: ValidTagsSource::from_cli_opt(valid_tags),
                    verbose,
                },
            )
        }
        Commands::ServerGenerate {
            repo_dir,
            repo_config,
            html,
            html_template,
            output_type,
        } => {
            let mut sink = StdoutSink::new(output_type);
            let mut msglog = MessageLogger::new(&mut sink);
            server_generate(
                &mut msglog,
                &ServerGenerateOptions {
                    repo_dir,
                    repo_config: repo_config.filter(|p| !p.as_os_str().is_empty()),
                    html,
                    html_template: html_template.filter(|p| !p.as_os_str().is_empty()),
                },
            )
        }
        Commands::SyncWheels {
            manifest,
            wheels_dir,
            output_type,
        } => {
            let mut sink = StdoutSink::new(output_type);
            let mut msglog = MessageLogger::new(&mut sink);
            sync_manifest_wheels(
                &mut msglog,
                &SyncWheelsOptions {
                    manifest_path: manifest,
                    wheels_dir,
                },
            )
            .is_ok()
        }
        Commands::FetchWheels {
            github_repo,
            release,
            fallback_release,
            dists,
            pypi_packages,
            platforms,
            python_version,
            out_dir,
            clean,
            manifest,
            sync_manifest,
            token,
            github_api_base,
            pypi_index_base,
            output_type,
        } => {
            let mut sink = StdoutSink::new(output_type);
            let mut msglog = MessageLogger::new(&mut sink);

            let gh_repo = github_repo.filter(|s| !s.trim().is_empty());
            let pypi_specs: Vec<String> = pypi_packages
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            if gh_repo.is_none() && pypi_specs.is_empty() {
                msglog.fatal_error(
                    "specify at least one source: `--github-repo <owner/repo>` and/or `--pypi <pkg>`",
                );
                false
            } else {
                match resolve_target_platforms(&platforms, &manifest) {
                    Err(err) => {
                        msglog.fatal_error(err);
                        false
                    }
                    Ok(target_platforms) => {
                        let resolved_token = token
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| {
                                std::env::var("GITHUB_TOKEN")
                                    .ok()
                                    .filter(|s| !s.trim().is_empty())
                            })
                            .or_else(|| {
                                std::env::var("GH_TOKEN")
                                    .ok()
                                    .filter(|s| !s.trim().is_empty())
                            });

                        let mut all_ok = true;

                        if let Some(repo) = gh_repo {
                            let clean_dists: Vec<String> = dists
                                .into_iter()
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect();
                            let opts = GitHubReleaseFetchOptions {
                                repo,
                                release,
                                fallback_release: fallback_release.filter(|s| !s.trim().is_empty()),
                                distributions: clean_dists,
                                platforms: target_platforms.clone(),
                                python_version: python_version
                                    .clone()
                                    .filter(|s| !s.trim().is_empty()),
                                out_dir: out_dir.clone(),
                                clean,
                                token: resolved_token,
                                api_base: github_api_base,
                            };
                            if fetch_github_release_wheels(&mut msglog, &opts).is_err() {
                                all_ok = false;
                            }
                        }

                        if all_ok && !pypi_specs.is_empty() {
                            let parsed: Result<Vec<PyPiPackageReq>, String> = pypi_specs
                                .iter()
                                .map(|s| PyPiPackageReq::parse(s))
                                .collect();
                            match parsed {
                                Ok(packages) => {
                                    let opts = PyPiFetchOptions {
                                        packages,
                                        platforms: target_platforms,
                                        python_version: python_version
                                            .filter(|s| !s.trim().is_empty()),
                                        out_dir: out_dir.clone(),
                                        clean,
                                        index_base: pypi_index_base,
                                    };
                                    if fetch_pypi_wheels(&mut msglog, &opts).is_err() {
                                        all_ok = false;
                                    }
                                }
                                Err(err) => {
                                    msglog.fatal_error(err);
                                    all_ok = false;
                                }
                            }
                        }

                        if all_ok && sync_manifest {
                            let sync_opts = SyncWheelsOptions {
                                manifest_path: manifest,
                                wheels_dir: out_dir,
                            };
                            if sync_manifest_wheels(&mut msglog, &sync_opts).is_err() {
                                all_ok = false;
                            }
                        }

                        all_ok
                    }
                }
            }
        }
    };

    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
