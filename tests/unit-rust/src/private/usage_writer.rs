use super::{Arc, SqlWriter, database, export};
use rusqlite::functions::FunctionFlags;

#[test]
fn budget_and_export_checkpoint_holds_the_writer_during_sql() {
    let home = tempfile::tempdir().unwrap();
    let db = database::open(home.path()).unwrap();
    let writer = Arc::new(SqlWriter::default());
    let observed = writer.clone();
    // Observe the actual INSERT even when the exporter finishes between calls.
    db.create_scalar_function(
        "writer_held",
        0,
        FunctionFlags::SQLITE_INNOCUOUS,
        move |_| {
            Ok(matches!(
                observed.0.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ))
        },
    )
    .unwrap();
    db.execute_batch(
        "CREATE TEMP TABLE checkpoints(held INTEGER);
         CREATE TEMP TRIGGER checkpoint AFTER INSERT ON usage_export
         BEGIN INSERT INTO checkpoints VALUES(writer_held()); END;",
    )
    .unwrap();
    export::sync(&db, home.path(), &writer).unwrap();
    let held: bool = db
        .query_row("SELECT held FROM checkpoints", [], |r| r.get(0))
        .unwrap();
    assert!(held, "checkpoint raced the budget writer");
    assert!(writer.0.try_lock().is_ok());
}
