use std::sync::Mutex;

use super::*;
use crate::runtime::commands::{
    global_command_evaluator_factory, replace_command_evaluator_factory_for_test,
};

static REGISTRATION_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn factory_builds_js_evaluator_without_global_registration() {
    let evaluator = factory(Vec::new());
    let args = vec!["hello".to_owned(), "world".to_owned()];
    assert_eq!(
        evaluator.evaluate(
            &Context::background(),
            "${args[0]} ${args.join(\"-\")}",
            &args,
        ),
        "hello hello-world"
    );
}

#[test]
fn register_is_idempotent_and_installs_factory() {
    let _guard = REGISTRATION_LOCK.lock().unwrap();
    let original = replace_command_evaluator_factory_for_test(None);

    register();
    register();
    let evaluator = global_command_evaluator_factory().expect("factory registered")(Vec::new());
    assert_eq!(
        evaluator.evaluate(&Context::background(), "${1 + 2}", &[]),
        "3"
    );

    replace_command_evaluator_factory_for_test(original);
}
