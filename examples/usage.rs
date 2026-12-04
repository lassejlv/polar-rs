//! Track usage events and read a meter.
//!
//!     POLAR_ACCESS_TOKEN=polar_oat_... POLAR_METER_ID=... cargo run --example usage

use polar::{ActorInput, Environment, Polar, PolarOptions, TrackEvent, metadata};

#[tokio::main]
async fn main() -> polar::Result<()> {
    let polar = Polar::new(PolarOptions {
        access_token: std::env::var("POLAR_ACCESS_TOKEN").expect("set POLAR_ACCESS_TOKEN"),
        environment: Environment::Sandbox,
        ..Default::default()
    });

    let actor = polar.actor(ActorInput::external_customer("customer_123"));
    actor
        .track(TrackEvent {
            name: "api_request".into(),
            metadata: metadata! { "tokens" => 42, "model" => "small" },
            ..Default::default()
        })
        .await?;

    // Wait for delivery, as a serverless handler would before returning.
    polar.flush().await?;

    if let Ok(meter_id) = std::env::var("POLAR_METER_ID") {
        match actor.meter(meter_id).await? {
            Some(meter) => println!(
                "consumed {} of {}, balance {}",
                meter.consumed_units, meter.credited_units, meter.balance
            ),
            None => println!("no meter for this customer yet"),
        }
    }

    polar.close().await
}
