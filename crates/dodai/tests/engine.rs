//! The engine through its public API, with two products.
#![cfg(test)]
#![cfg(feature = "testkit")]

#[path = "common/toys.rs"]
mod toys;

use std::collections::HashSet;
use std::sync::Barrier;
use std::thread;

use dodai::op::{Idempotency, Op, OpKind, Operation};
use dodai::testkit::{TestHome, unreadable};
use dodai::{CallMeta, Engine, ErrorCode, Result, Tx};
use rusqlite::TransactionBehavior;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use toys::{
    IdDraw, IdDrawInput, ItemAdd, ItemAddInput, NoteInput, NoteWrite, ShelfEnv, add_with_key,
    diary_registry, open_diary, open_shelf, shelf_registry,
};

fn keyed(key: &str) -> CallMeta {
    CallMeta {
        idempotency_key: Some(key.to_owned()),
        ..CallMeta::default()
    }
}

fn shelf() -> (TestHome, Engine<ShelfEnv>) {
    let home = TestHome::new();
    let engine = open_shelf(home.home()).unwrap();
    (home, engine)
}

fn call(engine: &Engine<ShelfEnv>, op: &str, input: Value) -> Result<Value> {
    engine.call(op, input, &CallMeta::default())
}

fn add(engine: &Engine<ShelfEnv>, name: &str, count: u32) -> String {
    let added = call(engine, "item_add", json!({"name": name, "count": count})).unwrap();
    added["item_id"].as_str().unwrap().to_owned()
}

fn item_count(engine: &Engine<ShelfEnv>) -> u64 {
    call(engine, "item_count", json!({})).unwrap()["items"]
        .as_u64()
        .unwrap()
}

fn on_hand(engine: &Engine<ShelfEnv>, id: &str) -> u64 {
    call(engine, "item_get", json!({"item_id": id})).unwrap()["count"]
        .as_u64()
        .unwrap()
}

#[test]
fn each_product_answers_from_its_own_registry() {
    let (_shelf_home, shelf) = shelf();
    let diary_home = TestHome::new();
    let diary = open_diary(diary_home.home()).unwrap();

    let note = diary
        .call("note_write", json!({"text": "dear"}), &CallMeta::default())
        .unwrap();
    assert_eq!(note["signed"], "yours truly");
    let typed = diary
        .run::<NoteWrite>(
            NoteInput {
                text: "again".to_owned(),
            },
            &CallMeta::default(),
        )
        .unwrap();
    assert_eq!(typed.output.signed, diary.env().signature);
    add(&shelf, "Saw", 1);

    let error = shelf
        .call("note_write", json!({"text": "x"}), &CallMeta::default())
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::UNKNOWN_OP);
    let error = diary
        .call("item_count", json!({}), &CallMeta::default())
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::UNKNOWN_OP);
    assert!(diary.registry().get("item_add").is_none());
    assert!(shelf.registry().get("note_write").is_none());
    assert_eq!(diary_registry().iter().count(), 1);
}

#[test]
fn a_store_of_one_product_is_foreign_to_the_other() {
    let home = TestHome::new();
    drop(open_shelf(home.home()).unwrap());
    std::fs::copy(home.path().join("shelf.db"), home.path().join("diary.db")).unwrap();
    let error = open_diary(home.home()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::STORE);
    assert_eq!(error.details()["reason"], "not_a_diary_store");
}

#[test]
fn what_is_written_is_read_again_after_reopening() {
    let (home, engine) = shelf();
    let meta = CallMeta {
        actor: "me".to_owned(),
        ..CallMeta::default()
    };
    let input = json!({"name": "Saw", "kind": "tool", "count": 2});
    let added = engine.call("item_add", input, &meta).unwrap();
    assert!(added.get("replayed").is_none());
    drop(engine);

    let engine = open_shelf(home.home()).unwrap();
    let item = call(&engine, "item_get", json!({"item_id": added["item_id"]})).unwrap();
    assert_eq!(item["name"], "Saw");
    assert_eq!(item["kind"], "tool");
    assert_eq!(item["added_by"], "me");
}

#[test]
fn a_replay_repeats_neither_prepare_nor_run() {
    let (_home, engine) = shelf();
    let input = json!({"name": "Saw"});
    let first = engine.call("item_add", input.clone(), &keyed("k")).unwrap();
    // The same request, with its defaults written out and its key in the input.
    let same = json!({"name": "Saw", "count": 0, "labels": {}, "idempotency_key": "k"});
    let second = call(&engine, "item_add", same).unwrap();
    assert_eq!(second["replayed"], true);
    assert_eq!(second["item_id"], first["item_id"]);
    assert_eq!(second["prepared"], 1);
    assert_eq!(engine.env().prepared.get(), 1);
    assert_eq!(engine.env().runs.get(), 1);
    assert_eq!(item_count(&engine), 1);

    // The typed call says it too.
    let input: ItemAddInput = serde_json::from_value(input).unwrap();
    assert!(engine.run::<ItemAdd>(input, &keyed("k")).unwrap().replayed);
}

#[test]
fn a_key_belongs_to_one_request_of_one_operation() {
    let (_home, engine) = shelf();
    add_with_key(&engine, "Saw", "k").unwrap();
    let error = add_with_key(&engine, "Axe", "k").unwrap_err();
    assert_eq!(error.code(), ErrorCode::IDEMPOTENCY_CONFLICT);
    assert_eq!(item_count(&engine), 1);
    // Another operation has its own keys.
    let id = add(&engine, "Nail", 5);
    let take = json!({"item_id": id, "count": 1});
    assert!(engine.call("item_take", take, &keyed("k")).is_ok());
}

#[test]
fn two_keys_for_one_call_and_bad_keys_are_refused() {
    let (_home, engine) = shelf();
    for key in [json!("other"), json!(5), json!(""), json!("x".repeat(129))] {
        let input = json!({"name": "Saw", "idempotency_key": key});
        let error = engine.call("item_add", input, &keyed("k")).unwrap_err();
        assert_eq!(error.code(), ErrorCode::INVALID_INPUT);
        assert_eq!(error.details()["field"], "idempotency_key");
    }
    assert_eq!(item_count(&engine), 0);
}

#[test]
fn an_error_rolls_back_the_effect_and_the_key() {
    let (_home, engine) = shelf();
    engine.env().fails.set(true);
    let error = add_with_key(&engine, "Saw", "k").unwrap_err();
    assert_eq!(error.code(), ErrorCode::IO);
    assert_eq!(item_count(&engine), 0);
    engine.env().fails.set(false);
    let reply = engine
        .call("item_add", json!({"name": "Saw"}), &keyed("k"))
        .unwrap();
    assert!(reply.get("replayed").is_none());
    assert_eq!(item_count(&engine), 1);
}

#[test]
fn a_failed_prepare_returns_the_answer_recorded_meanwhile() {
    let (_home, engine) = shelf();
    engine.env().overtaken.set(Some(&["Saw"]));
    let reply = engine
        .call("item_add", json!({"name": "Saw"}), &keyed("k"))
        .unwrap();
    assert_eq!(reply["replayed"], true);
    assert_eq!(engine.env().runs.get(), 0);
    assert_eq!(item_count(&engine), 1);
}

#[test]
fn a_failed_prepare_finds_the_key_used_for_another_input() {
    let (_home, engine) = shelf();
    engine.env().overtaken.set(Some(&["Axe"]));
    let error = add_with_key(&engine, "Saw", "k").unwrap_err();
    assert_eq!(error.code(), ErrorCode::IDEMPOTENCY_CONFLICT);
    assert_eq!(item_count(&engine), 1);
}

#[test]
fn a_failed_prepare_without_a_recorded_answer_is_its_error() {
    let (home, engine) = shelf();
    // With a key and nothing recorded. The lookup does not wait for another writer.
    let other = open_shelf(home.home()).unwrap();
    let writer = other
        .database()
        .begin(TransactionBehavior::Immediate)
        .unwrap();
    engine.env().overtaken.set(Some(&[]));
    let error = add_with_key(&engine, "Saw", "k").unwrap_err();
    assert_eq!(error.code(), ErrorCode::IO);
    assert_eq!(error.message(), "the file is gone");
    drop(writer);

    // Without a key, whatever is recorded.
    engine.env().overtaken.set(Some(&["Saw"]));
    let error = call(&engine, "item_add", json!({"name": "Saw"})).unwrap_err();
    assert_eq!(error.message(), "the file is gone");
    assert_eq!(item_count(&engine), 1);
}

#[test]
fn an_unreadable_remembered_response_says_that_the_call_took_effect() {
    let (_home, engine) = shelf();
    add_with_key(&engine, "Saw", "k").unwrap();
    engine
        .database()
        .connection()
        .execute("UPDATE idempotency SET response = '{}'", [])
        .unwrap();
    let error = add_with_key(&engine, "Saw", "k").unwrap_err();
    assert_eq!(error.code(), ErrorCode::INTERNAL);
    assert!(error.hint().unwrap().contains("did take effect"));
}

#[test]
fn a_required_key_has_to_be_given() {
    let (_home, engine) = shelf();
    let id = add(&engine, "Nail", 5);
    let take = json!({"item_id": id, "count": 2});
    let error = call(&engine, "item_take", take.clone()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::IDEMPOTENCY_KEY_REQUIRED);
    assert_eq!(on_hand(&engine, &id), 5);
    for _ in 0..2 {
        let left = engine.call("item_take", take.clone(), &keyed("t")).unwrap();
        assert_eq!(left["left"], 3);
    }
    assert_eq!(on_hand(&engine, &id), 3);
    let schema = &engine.registry().get("item_take").unwrap().input_schema;
    assert!(
        schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("idempotency_key"))
    );
}

#[test]
fn a_refused_key_changes_nothing() {
    let (_home, engine) = shelf();
    let id = add(&engine, "Nail", 5);
    for (input, meta) in [
        (
            json!({"item_id": id, "idempotency_key": "k"}),
            CallMeta::default(),
        ),
        (json!({"item_id": id}), keyed("k")),
    ] {
        let error = engine.call("item_lend", input, &meta).unwrap_err();
        assert_eq!(error.code(), ErrorCode::IDEMPOTENCY_KEY_REFUSED);
    }
    assert_eq!(on_hand(&engine, &id), 5);
    let lend = engine.registry().get("item_lend").unwrap();
    assert!(
        lend.input_schema["properties"]
            .get("idempotency_key")
            .is_none()
    );
    assert!(lend.output_schema["properties"].get("replayed").is_none());
    let add = engine.registry().get("item_add").unwrap();
    assert!(
        add.input_schema["properties"]
            .get("idempotency_key")
            .is_some()
    );
    assert!(add.output_schema["properties"].get("replayed").is_some());
    assert_eq!(
        lend.kind,
        OpKind::Write {
            idempotency: Idempotency::Refused
        }
    );
    assert_eq!(
        call(&engine, "item_lend", json!({"item_id": id})).unwrap()["left"],
        4
    );
}

#[test]
fn ids_rise_within_a_transaction() {
    let (_home, engine) = shelf();
    let mut all = HashSet::new();
    for _ in 0..2 {
        let input = IdDrawInput { count: 10_000 };
        let ids = engine
            .run::<IdDraw>(input, &CallMeta::default())
            .unwrap()
            .output
            .ids;
        assert!(ids.is_sorted_by(|a, b| a < b && a.to_string() < b.to_string()));
        all.extend(ids);
    }
    assert_eq!(all.len(), 20_000);
}

#[test]
fn the_output_types_of_the_toys_can_be_read_back() {
    for operation in shelf_registry().iter() {
        assert_eq!(operation.unreadable_outputs, [""; 0], "{}", operation.name);
    }
    for operation in diary_registry().iter() {
        assert_eq!(operation.unreadable_outputs, [""; 0], "{}", operation.name);
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct BadItem {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    good: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    bad: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct BadOutput {
    items: Vec<BadItem>,
}

struct Bad;

impl Op<ShelfEnv> for Bad {
    const NAME: &'static str = "bad_get";
    const DESCRIPTION: &'static str = "";
    const KIND: OpKind = OpKind::Read;
    type Input = IdDrawInput;
    type Output = BadOutput;
    type Prepared = ();

    fn run(_: &Tx<'_, ShelfEnv>, _: &IdDrawInput, (): ()) -> Result<BadOutput> {
        Ok(BadOutput { items: Vec::new() })
    }
}

#[test]
fn a_skipped_field_without_a_default_is_found() {
    let expected = ["/properties/items/items/required: \"bad\""];
    assert_eq!(unreadable::<BadOutput>(), expected);
    assert_eq!(Operation::of::<Bad>().unreadable_outputs, expected);
}

/// Runs `work` on four handles that start at the same moment.
fn race<T: Send>(home: &TestHome, work: impl Fn(&Engine<ShelfEnv>, usize) -> T + Sync) -> Vec<T> {
    let handles: Vec<_> = (0..4).map(|_| open_shelf(home.home()).unwrap()).collect();
    let barrier = Barrier::new(handles.len());
    thread::scope(|scope| {
        let workers: Vec<_> = handles
            .into_iter()
            .enumerate()
            .map(|(index, engine)| {
                let (barrier, work) = (&barrier, &work);
                scope.spawn(move || {
                    barrier.wait();
                    work(&engine, index)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect()
    })
}

#[test]
fn one_key_from_many_threads_has_one_effect() {
    let (home, engine) = shelf();
    let id = add(&engine, "Nail", 100);
    let take = json!({"item_id": id, "count": 1});
    let mut answers = race(&home, |engine, _| {
        engine.call("item_take", take.clone(), &keyed("k")).unwrap()
    });
    let replayed = answers
        .iter_mut()
        .filter_map(|answer| answer.as_object_mut().unwrap().remove("replayed"))
        .count();
    assert_eq!(replayed, 3);
    assert!(answers.iter().all(|answer| answer["left"] == 99));
    assert_eq!(on_hand(&engine, &id), 99);
}

#[test]
fn one_key_with_different_inputs_from_many_threads_has_one_effect() {
    let (home, engine) = shelf();
    let id = add(&engine, "Nail", 100);
    let answers = race(&home, |engine, index| {
        let take = json!({"item_id": id, "count": index + 1});
        engine.call("item_take", take, &keyed("k"))
    });
    assert_eq!(answers.iter().filter(|answer| answer.is_ok()).count(), 1);
    for error in answers.iter().filter_map(|answer| answer.as_ref().err()) {
        assert_eq!(error.code(), ErrorCode::IDEMPOTENCY_CONFLICT);
    }
    let winner = answers.iter().position(|answer| answer.is_ok()).unwrap();
    assert_eq!(on_hand(&engine, &id), 99 - winner as u64);
}

#[test]
fn many_threads_never_take_more_than_there_is() {
    let (home, engine) = shelf();
    let id = add(&engine, "Nail", 7);
    let answers = race(&home, |engine, index| {
        let take = json!({"item_id": id, "count": 3});
        engine.call("item_take", take, &keyed(&index.to_string()))
    });
    assert_eq!(answers.iter().filter(|answer| answer.is_ok()).count(), 2);
    for error in answers.iter().filter_map(|answer| answer.as_ref().err()) {
        assert_eq!(error.code(), ErrorCode::CONFLICT);
    }
    assert_eq!(on_hand(&engine, &id), 1);
}

#[test]
fn an_engine_can_move_to_another_thread() {
    fn is_send<T: Send>() {}
    is_send::<Engine<ShelfEnv>>();
}
