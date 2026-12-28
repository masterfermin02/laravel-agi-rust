//! The package inside an application.

use laravel::console::Signal;
use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel_agi::{Agi, AgiRouter, Ami, AmiConfig, FakeAgi, FastAgiConfig, RegistersAgi as _, ScriptNotFound};

struct Queues(&'static str);

async fn support(mut agi: Agi, queues: Inject<Queues>) -> laravel::Result<()> {
    let language = agi.request().query("lang").unwrap_or("en").to_owned();
    agi.set_variable("QUEUE", format!("{}-{language}", queues.0)).await?;

    Ok(())
}

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(laravel_agi::service_provider());
        })
        .with_services(|app| {
            app.instance(Queues("sales"));
            app.agi().script("ivr/support", support).script("closure", async |mut agi: Agi| {
                agi.answer().await?;
                Ok(())
            });
        })
}

fn create() -> Application {
    configure().create()
}

#[laravel::test(app = create)]
async fn runs_handlers_with_their_services(app: Application) {
    let router = app.resolve::<AgiRouter>().await;

    let fake = FakeAgi::new().with("agi_network_script", "ivr/support?lang=es");
    router.dispatch("/ivr/support", fake.agi()).await.unwrap();
    fake.assert_sent("SET VARIABLE QUEUE sales-es");

    let fake = FakeAgi::new();
    router.dispatch("closure", fake.agi()).await.unwrap();
    fake.assert_sent("ANSWER");

    let error = router.dispatch("missing", FakeAgi::new().agi()).await.unwrap_err();
    assert!(error.downcast_ref::<ScriptNotFound>().is_some());
}

#[laravel::test]
async fn reads_its_settings_from_the_environment() {
    let app = configure().with_envs([("FASTAGI_PORT", "4600"), ("AMI_SECRET", "s"), ("AMI_TIMEOUT", "3")]).create();

    let agi = app.config().section::<FastAgiConfig>();
    assert_eq!((agi.host.as_str(), agi.port, agi.max_connections), ("127.0.0.1", 4600, 1000));
    let ami = app.config().section::<AmiConfig>();
    assert_eq!((ami.secret.as_str(), ami.timeout.as_secs()), ("s", 3));
}

#[laravel::test(app = create)]
async fn the_ami_client_can_be_faked(app: Application) {
    let ami = app.swap(Ami::fake());

    app.resolve::<Ami>().await.command("core reload").await.unwrap();

    assert_eq!(ami.sent()[0].get("Command"), Some("core reload"));
}

#[laravel::test(app = create)]
async fn the_server_starts_and_stops(app: Application) {
    app.command("agi:serve --port=0")
        .sends_signal(Signal::Interrupt)
        .await
        .assert_successful()
        .assert_error_output_contains("FastAGI server listening on [agi://127.0.0.1:");
}
