mod billing_cli;
mod operator_cli;
mod push_cli;

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::admin::bootstrap_admin;
use qrcardapio::application::auth::{cleanup_expired_sessions, create_password_reset_token};
use qrcardapio::application::bench_gen::generate_benchmark_dataset;
use qrcardapio::application::demo_menu::seed_public_demo;
use qrcardapio::application::publishing::{PublishLocks, republish_report};
use qrcardapio::application::seed::seed_demo_establishment;
use qrcardapio::config::{Config, LogFormat};
use qrcardapio::infrastructure::database::{backup_sqlite_into, init_pool, restore_sqlite_from};
use qrcardapio::infrastructure::security::PasswordService;

#[derive(Debug, Parser)]
#[command(
    name = "qrcardapio",
    about = "QR Cardapio SaaS server and operations CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the HTTP web server (default if no subcommand is given)
    Serve,
    /// Database maintenance commands
    Db {
        #[command(subcommand)]
        action: DbCommands,
    },
    /// Operational administrator commands
    Admin {
        #[command(subcommand)]
        action: AdminCommands,
    },
    /// Seed a deterministic demo restaurant (generates random password)
    Seed {
        #[arg(long)]
        password: Option<String>,
    },
    /// Rebuild the read-only public hamburger menu at its fixed demonstration address
    SeedPublicDemo,
    /// Rebuild published menus and eligible Delivery storefronts
    RepublishAll,
    /// SaaS billing provider operations (Inter webhook registration and renewal pass)
    Billing {
        #[command(subcommand)]
        action: billing_cli::BillingCommands,
    },
    /// QR Analytics maintenance
    Analytics {
        #[command(subcommand)]
        action: AnalyticsCommands,
    },
    /// Audited platform-operator commands: entitlement grants and suspension
    Operator {
        #[command(subcommand)]
        action: operator_cli::OperatorCommands,
    },
    /// Web Push VAPID key utilities
    Push {
        #[command(subcommand)]
        action: push_cli::PushCommands,
    },
    /// Generate multi-tenant synthetic data for reproducible benchmarks
    BenchGen {
        #[arg(long, default_value_t = 100)]
        establishments: usize,
        #[arg(long, default_value_t = 12)]
        items_per_establishment: usize,
        #[arg(long, default_value_t = 5)]
        publish_sample: usize,
    },
}

#[derive(Debug, Subcommand)]
enum DbCommands {
    /// Run pending SQLite migrations
    Migrate,
    /// Create a consistent online SQLite backup via VACUUM INTO
    Backup {
        #[arg(long)]
        output: PathBuf,
    },
    /// Restore a verified SQLite backup file (run while server is stopped)
    Restore {
        #[arg(long)]
        input: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum AnalyticsCommands {
    /// Rebuild the live aggregates of every establishment from the event outbox
    Rebuild,
}

#[derive(Debug, Subcommand)]
enum AdminCommands {
    /// Bootstrap an operational administrator account
    Create {
        #[arg(long)]
        email: String,
        #[arg(long)]
        password: String,
    },
    /// Issue a one-time 1-hour password recovery token for an account
    ResetToken {
        #[arg(long)]
        email: String,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    init_tracing(&config);

    let cli = Cli::parse();
    match cli.command.unwrap_or(Commands::Serve) {
        Commands::Serve => run_server(config).await?,
        Commands::Db { action } => match action {
            DbCommands::Migrate => {
                let pool = init_pool(&config).await?;
                pool.close().await;
                tracing::info!("database migrations applied successfully");
            }
            DbCommands::Backup { output } => {
                let pool = init_pool(&config).await?;
                backup_sqlite_into(&pool, &output).await?;
                pool.close().await;
                tracing::info!(output = %output.display(), "database backup completed and verified");
            }
            DbCommands::Restore { input } => {
                restore_sqlite_from(&input, &config.db_path()).await?;
                tracing::info!(input = %input.display(), "database restore completed");
            }
        },
        Commands::Admin { action } => match action {
            AdminCommands::Create { email, password } => {
                let pool = init_pool(&config).await?;
                let passwords = PasswordService::new();
                let acc = bootstrap_admin(&pool, &passwords, &email, &password).await?;
                pool.close().await;
                println!("Admin account created: {} ({})", acc.email, acc.id);
            }
            AdminCommands::ResetToken { email } => {
                let pool = init_pool(&config).await?;
                let token = create_password_reset_token(&pool, &email).await?;
                pool.close().await;
                println!("One-time recovery token (valid 1 hour): {token}");
            }
        },
        Commands::Seed { password } => {
            let pool = init_pool(&config).await?;
            let passwords = PasswordService::new();
            let locks = PublishLocks::default();
            let out = seed_demo_establishment(&pool, &config, &passwords, &locks, password).await?;
            pool.close().await;
            println!(
                "Seeded '{}' -> {} (owner: {}, password: {})",
                out.slug, out.public_url, out.email, out.password
            );
        }
        Commands::SeedPublicDemo => {
            let pool = init_pool(&config).await?;
            seed_public_demo(&pool, &config).await?;
            pool.close().await;
        }
        Commands::RepublishAll => {
            let pool = init_pool(&config).await?;
            let locks = PublishLocks::default();
            let enforcement =
                qrcardapio::application::payments::BillingGateways::from_config(&config)?
                    .enforcement();
            let menu_report = republish_report(
                &pool,
                &config,
                &locks,
                qrcardapio::domain::commercial::catalog(),
                enforcement,
            )
            .await?;
            let storefront_report =
                qrcardapio::application::delivery::publishing::republish_report(
                    &pool,
                    &config,
                    qrcardapio::domain::commercial::catalog(),
                    &locks,
                )
                .await?;
            pool.close().await;
            println!(
                "Republished {} menu snapshots ({} unchanged, {} skipped, {} failed) and {} storefronts ({} skipped, {} failed).",
                menu_report.republished,
                menu_report.unchanged,
                menu_report.skipped,
                menu_report.failed,
                storefront_report.republished,
                storefront_report.skipped,
                storefront_report.failed
            );
            if qrcardapio::application::delivery::publishing::republish_failed(
                menu_report,
                storefront_report,
            ) {
                return Err("republish-all failed for every attempted snapshot".into());
            }
        }
        Commands::Analytics { action } => match action {
            AnalyticsCommands::Rebuild => {
                let pool = init_pool(&config).await?;
                qrcardapio::application::analytics::jobs::rebuild(&pool).await?;
                pool.close().await;
                println!("Live aggregates cleared. The running server replays the outbox.");
            }
        },
        Commands::Operator { action } => operator_cli::run(&config, action).await?,
        Commands::Push { action } => push_cli::run(action)?,
        Commands::Billing { action } => billing_cli::run(&config, action).await?,
        Commands::BenchGen {
            establishments,
            items_per_establishment,
            publish_sample,
        } => {
            let pool = init_pool(&config).await?;
            let locks = PublishLocks::default();
            let stats = generate_benchmark_dataset(
                &pool,
                &config,
                &locks,
                establishments,
                items_per_establishment,
                publish_sample,
            )
            .await?;
            pool.close().await;
            println!(
                "Generated {} establishments ({} categories, {} products), published {} snapshots in {} ms. First slug: {}. SQLite size: {} bytes",
                stats.establishments_created,
                stats.categories_created,
                stats.products_created,
                stats.menus_published,
                stats.elapsed_ms,
                stats.first_slug.as_deref().unwrap_or("none"),
                stats.db_bytes
            );
        }
    }

    Ok(())
}

async fn run_server(config: Config) -> Result<(), Box<dyn std::error::Error>> {
    let push_sender = qrcardapio::infrastructure::web_push::WebPushSender::from_env()?;
    let pool = init_pool(&config).await?;
    seed_public_demo(&pool, &config).await?;
    let bind_addr = config.bind_addr;
    let mut state = AppState::new(config, pool.clone());
    state.staff_push_public_key = push_sender.as_ref().map(|sender| sender.public_key());

    let maint_pool = pool.clone();
    let maint_config = state.config.clone();
    let maint_catalog = state.commercial_catalog.clone();
    let maint_locks = state.publish_locks.clone();
    let mcp_enabled = state.config.mcp_enabled;
    let google_enabled = state.google.is_some();
    let maint_limiters = state.rate_limiters.clone();
    let maint_inter = state.billing.inter.clone();
    let maint_enforcement = state.billing.enforcement();
    qrcardapio::jobs::refresh_custom_domains(&state).await;
    let minute_jobs = tokio::spawn(qrcardapio::jobs::run_every_minute(state.clone()));
    let maintenance = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
        let mut tick_count: u64 = 0;
        loop {
            interval.tick().await;
            let _ = cleanup_expired_sessions(&maint_pool).await;
            if tick_count.is_multiple_of(24) {
                match qrcardapio::application::delivery::ratings::refresh_storefront_ratings_batch(
                    &maint_pool,
                    &maint_config,
                    &maint_catalog,
                    &maint_locks,
                    100,
                )
                .await
                {
                    Ok(0) => {}
                    Ok(count) => {
                        tracing::info!(count, "Storefront average ratings refreshed");
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Storefront average rating refresh failed");
                    }
                }
                match qrcardapio::application::subscription_expiry::emit_expired_subscriptions(
                    &maint_pool,
                    &maint_catalog,
                    maint_enforcement,
                    qrcardapio::domain::billing::billing_now().date_naive(),
                )
                .await
                {
                    Ok(0) => {}
                    Ok(count) => tracing::info!(count, "Expired subscription events emitted"),
                    Err(error) => tracing::warn!(%error, "Subscription expiry sweep failed"),
                }
            }
            tick_count = tick_count.wrapping_add(1);
            if let Err(error) = qrcardapio::application::audit::prune_expired(&maint_pool).await {
                tracing::warn!(%error, "Audit log retention cleanup failed");
            }
            if let Err(error) =
                qrcardapio::application::team::cleanup_old_invitations(&maint_pool).await
            {
                tracing::warn!(%error, "Member invitation cleanup failed");
            }
            if let Err(error) = qrcardapio::application::data_export::sweep(
                &maint_pool,
                &maint_config,
                chrono::Utc::now(),
            )
            .await
            {
                tracing::warn!(
                    cause = %qrcardapio::application::data_export::error_class(&error),
                    "Data export sweep failed"
                );
            }
            if mcp_enabled
                && let Err(error) =
                    qrcardapio::infrastructure::database::queries::mcp_oauth::cleanup(
                        &maint_pool,
                        chrono::Utc::now().timestamp(),
                    )
                    .await
            {
                tracing::warn!(%error, "MCP cleanup failed");
            }
            if google_enabled
                && let Err(error) =
                    qrcardapio::infrastructure::database::queries::google::prune_flows(
                        &maint_pool,
                        chrono::Utc::now().timestamp(),
                    )
                    .await
            {
                tracing::warn!(%error, "Google OIDC cleanup failed");
            }
            if let Some(inter) = &maint_inter {
                match qrcardapio::application::billing_inter::run_cycle(&maint_pool, inter).await {
                    Ok((issued, reconciled)) => {
                        tracing::info!(issued, reconciled, "Inter billing cycle completed");
                    }
                    Err(error) => tracing::warn!(%error, "Inter billing cycle failed"),
                }
            }
            maint_limiters.prune_stale();
        }
    });

    let analytics_stop = std::sync::Arc::new(tokio::sync::Notify::new());
    let analytics = tokio::spawn(qrcardapio::application::analytics::jobs::run(
        pool.clone(),
        state.config.clone(),
        state.menu_views.clone(),
        analytics_stop.clone(),
    ));

    let router = build_router(state.clone());
    let listener = TcpListener::bind(bind_addr).await?;
    let commerce_pool = pool.clone();
    let enforcement = state.billing.enforcement();
    let commerce_kitchen_revisions = state.kitchen_revisions.clone();
    let commerce = tokio::spawn(async move {
        qrcardapio::application::commerce::worker::run(
            &commerce_pool,
            push_sender,
            enforcement,
            commerce_kitchen_revisions,
        )
        .await;
    });
    let connect_sender = state.connect_webhook_key.clone().map(|key| {
        let sender = qrcardapio::infrastructure::connect::WebhookSender::new(key);
        let (pool, catalog) = (pool.clone(), state.commercial_catalog.clone());
        tokio::spawn(async move {
            qrcardapio::application::connect::dispatcher::run(
                &pool,
                &sender,
                &catalog,
                enforcement,
            )
            .await;
        })
    });
    let (connect_pool, connect_logs) = (pool.clone(), state.connect_logs.clone());
    let connect_maintenance = tokio::spawn(async move {
        qrcardapio::application::connect::maintenance::run(&connect_pool, &connect_logs).await;
    });
    let automation_pool = pool.clone();
    let automation_ctx = qrcardapio::application::connect::automations::runner::RunnerCtx {
        catalog: state.commercial_catalog.clone(),
        enforcement,
        webhook_key_present: state.connect_webhook_key.is_some(),
    };
    let connect_automations = tokio::spawn(async move {
        qrcardapio::application::connect::automations::runner::run(
            &automation_pool,
            automation_ctx,
        )
        .await;
    });
    let export_pool = pool.clone();
    let export_config = (*state.config).clone();
    let data_export_worker = tokio::spawn(async move {
        qrcardapio::application::data_export::worker::run(export_pool, export_config).await;
    });
    tracing::info!(addr = %listener.local_addr()?, "QR Cardapio server listening");

    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    maintenance.abort();
    minute_jobs.abort();
    commerce.abort();
    connect_maintenance.abort();
    connect_automations.abort();
    data_export_worker.abort();
    let _ = commerce.await;
    let _ = data_export_worker.await;
    analytics_stop.notify_one();
    if let Err(error) = analytics.await {
        tracing::warn!(%error, "Analytics job stopped unexpectedly");
    }
    let _ = connect_maintenance.await;
    let _ = connect_automations.await;
    if let Some(sender) = connect_sender {
        sender.abort();
        let _ = sender.await;
    }
    if let Err(error) = state.connect_logs.flush(&pool).await {
        tracing::warn!(%error, "QR Connect request log flush failed");
    }
    pool.close().await;
    tracing::info!("server shut down gracefully");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

fn init_tracing(config: &Config) {
    let filter = EnvFilter::try_new(&config.log_level).unwrap_or_else(|_| EnvFilter::new("info"));
    match config.log_format {
        LogFormat::Json => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .json()
                .init();
        }
        LogFormat::Pretty => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .compact()
                .init();
        }
    }
}
