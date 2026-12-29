//! One call of Chromium's DevTools protocol, and its answer.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use cef::*;
use serde_json::Value;

pub(crate) type Done = Box<dyn FnOnce(Result<Value, String>)>;

thread_local! {
    static CALLS: RefCell<HashMap<i32, (Done, Registration)>> = RefCell::default();
    static NEXT: Cell<i32> = const { Cell::new(0x5_0000) };
}

/// Calls `method` in the page of `browser`; `params` are its texts,
/// whole numbers and switches.
pub(crate) fn call(browser: &Browser, method: &str, params: &[(&str, Value)], done: Done) {
    let Some(host) = browser.host() else { return done(Err("The page is not open".into())) };
    let mut observer = Observer::new();
    let Some(registration) = host.add_dev_tools_message_observer(Some(&mut observer)) else {
        return done(Err("Cannot reach the page".into()));
    };
    let id = NEXT.replace(NEXT.get() + 1);
    let mut dict = dictionary_value_create();
    if let Some(d) = dict.as_mut() {
        for (key, value) in params {
            match value {
                Value::Bool(b) => d.set_bool(Some(&(*key).into()), *b as _),
                Value::Number(n) => d.set_int(Some(&(*key).into()), n.as_i64().unwrap_or_default() as _),
                other => d.set_string(Some(&(*key).into()), Some(&other.as_str().unwrap_or_default().into())),
            };
        }
    }
    CALLS.with_borrow_mut(|c| c.insert(id, (done, registration)));
    if host.execute_dev_tools_method(id, Some(&method.into()), dict.as_mut()) == 0 {
        finish(id, false, None);
    }
}

fn finish(id: i32, success: bool, result: Option<&[u8]>) {
    let Some((done, _registration)) = CALLS.with_borrow_mut(|c| c.remove(&id)) else { return };
    let data = result.and_then(|r| serde_json::from_slice::<Value>(r).ok());
    done(match data {
        Some(data) if success => Ok(data),
        data => Err(data.and_then(|d| Some(d.get("message")?.as_str()?.to_string())).unwrap_or_default()),
    });
}

wrap_dev_tools_message_observer! {
    struct Observer {}

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: ::std::os::raw::c_int,
            success: ::std::os::raw::c_int,
            result: Option<&[u8]>,
        ) {
            finish(message_id, success != 0, result);
        }
    }
}
