mod common;
mod database;
mod page;
mod query;
mod record;
mod schema;

use anyhow::{Result, bail};
use std::fs::File;

use crate::page::{Page, read_page_size};
use database::Database;
use query::SelectQuery;

fn main() -> Result<()> {
    // Parse arguments
    let args = std::env::args().collect::<Vec<_>>();
    match args.len() {
        0 | 1 => bail!("Missing <database path> and <command>"),
        2 => bail!("Missing <command>"),
        _ => {}
    }

    // Parse command and act accordingly
    let db_path = &args[1];
    let command = &args[2];
    match command.as_str() {
        ".dbinfo" => {
            let mut file = File::open(db_path).unwrap();
            let page_size = read_page_size(&mut file);
            let first_page = Page::read(&mut file, 1, page_size);

            // You can use print statements as follows for debugging, they'll be visible when running tests.
            eprintln!("Logs from your program will appear here!");

            println!("database page size: {}", page_size);
            println!("number of tables: {}", first_page.header.num_cells);
        }

        ".tables" => {
            let mut file = File::open(db_path)?;
            let database = Database::new(&mut file);
            let result = database
                .schema_entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<&str>>()
                .join(" ");
            print!("{}", result);
        }

        command => {
            let mut file = File::open(db_path)?;
            let query = SelectQuery::new(command);
            let database = Database::new(&mut file);
            let table = database.table_by_name(&query.tbl_name);
            query::handle_query(&mut file, &database, &table, &query);
        }
    }

    Ok(())
}
