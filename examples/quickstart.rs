//! List products, create a checkout and look up a customer.
//!
//!     POLAR_ACCESS_TOKEN=polar_oat_... cargo run --example quickstart

use polar::models::{CheckoutProductsCreate, ProductsListQuery};
use polar::{Environment, Polar, PolarOptions};

#[tokio::main]
async fn main() -> polar::Result<()> {
    let polar = Polar::new(PolarOptions {
        access_token: std::env::var("POLAR_ACCESS_TOKEN").expect("set POLAR_ACCESS_TOKEN"),
        environment: Environment::Sandbox,
        ..Default::default()
    });

    // One page, like `polar.products.list({ is_archived: false, limit: 10 })`.
    let page = polar
        .products
        .list(ProductsListQuery {
            is_archived: Some(false),
            limit: Some(10),
            ..Default::default()
        })
        .await?;
    println!("{} products", page.pagination.total_count);

    // Every product, like `polar.products.iterList()`.
    let mut products = polar.products.iter_list(None);
    while let Some(product) = products.try_next().await? {
        println!("- {} ({})", product.name, product.id);
    }

    // A checkout for the first product.
    if let Some(product) = page.items.first() {
        let checkout = polar
            .checkouts
            .create(CheckoutProductsCreate {
                products: vec![product.id.clone()],
                success_url: Some("https://example.com/thanks".into()),
                ..Default::default()
            })
            .await?;
        println!("checkout: {}", checkout.url);
    }

    // A customer by your own ID, handling "not found".
    match polar.customers.get_state_external("customer_123").await {
        Ok(state) => println!(
            "{} active subscriptions",
            state.active_subscriptions().len()
        ),
        Err(error) if error.is_not_found() => println!("no customer with that external ID"),
        Err(error) => return Err(error),
    }
    Ok(())
}
