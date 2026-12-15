
use sqlx::postgres::{PgPool, PgPoolOptions};

pub async fn connect_to_database(database_url: &str) -> Result<PgPool, sqlx::Error>{
  
  let connection_pool = PgPoolOptions::new()
                            .max_connections(5)
                            .connect(database_url)
                            .await?;

  println!("Connection successfull!");

  Ok(connection_pool)
}