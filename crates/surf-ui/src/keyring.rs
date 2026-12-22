//! The desktop's keyring over D-Bus (the Secret Service: GNOME Keyring,
//! KWallet, KeePassXC…). Calls block, and a locked keyring asks the user to
//! open it: use it off the main thread ([`with`]).

use std::collections::HashMap;

use gtk::gio;
use gtk::glib::{self, prelude::*};

pub type Item = glib::variant::ObjectPath;

const SECRETS: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";

pub struct Keyring {
    bus: gio::DBusConnection,
    context: glib::MainContext,
    session: Item,
}

/// Items found: open ones and locked ones.
#[derive(Default)]
pub struct Items {
    pub open: Vec<Item>,
    pub locked: Vec<Item>,
}

const MISSING: &str = "no Secret Service";

/// An error of [`with`]: this computer has no keyring.
pub fn missing(error: &str) -> bool {
    error == MISSING
}

/// Runs `f` with the keyring; an error when there is none.
pub fn with<T>(f: impl FnOnce(&Keyring) -> Result<T, String>) -> Result<T, String> {
    // (tests leave the keyring of whoever runs them alone)
    if cfg!(test) {
        return Err(MISSING.into());
    }
    let context = glib::MainContext::new();
    let c = context.clone();
    context.with_thread_default(move || f(&Keyring::connect(c)?)).map_err(|e| e.to_string())?
}

impl Keyring {
    fn connect(context: glib::MainContext) -> Result<Self, String> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(|e| e.to_string())?;
        // no keyring at all: no waiting for one to start
        let bus_call = |method: &str, args: glib::Variant| {
            bus.call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                2_000,
                gio::Cancellable::NONE,
            )
            .map_err(|e| format!("{method}: {e}"))
        };
        let running = bus_call("NameHasOwner", (SECRETS,).to_variant())?.child_value(0).get::<bool>() == Some(true);
        let startable = running
            || bus_call("ListActivatableNames", ().to_variant())?
                .child_value(0)
                .get::<Vec<String>>()
                .is_some_and(|names| names.iter().any(|n| n == SECRETS));
        // (tests of what happens without one)
        if !startable || std::env::var_os("SURF_KEYRING").is_some_and(|v| v == "none") {
            return Err("no Secret Service".into());
        }
        let mut keyring = Self { bus, context, session: Item::try_from(ROOT.to_string()).expect("a path") };
        let opened = keyring.call(ROOT, SERVICE, "OpenSession", ("plain", "".to_variant()).to_variant(), "(vo)")?;
        keyring.session = opened.child_value(1).get().ok_or("OpenSession: no session")?;
        Ok(keyring)
    }

    fn call(
        &self,
        path: &str,
        iface: &str,
        method: &str,
        args: glib::Variant,
        reply: &str,
    ) -> Result<glib::Variant, String> {
        self.bus
            .call_sync(
                Some(SECRETS),
                path,
                iface,
                method,
                Some(&args),
                Some(glib::VariantTy::new(reply).expect("a type")),
                gio::DBusCallFlags::NONE,
                5_000,
                gio::Cancellable::NONE,
            )
            .map_err(|e| format!("{method}: {e}"))
    }

    /// The items with all these attributes.
    pub fn search(&self, attributes: &[(&str, &str)]) -> Result<Items, String> {
        let found = self.call(ROOT, SERVICE, "SearchItems", (attribute_map(attributes),).to_variant(), "(aoao)")?;
        let list = |i| found.child_value(i).get::<Vec<Item>>().unwrap_or_default();
        Ok(Items { open: list(0), locked: list(1) })
    }

    /// Opens locked items (or collections), asking the user when needed;
    /// the ones that are open now.
    pub fn unlock(&self, items: Vec<Item>) -> Result<Vec<Item>, String> {
        if items.is_empty() {
            return Ok(items);
        }
        let reply = self.call(ROOT, SERVICE, "Unlock", (items.clone(),).to_variant(), "(aoo)")?;
        if self.prompt(reply.child_value(1).str().unwrap_or("/")) == Some(true) {
            return Ok(items);
        }
        Ok(reply.child_value(0).get().unwrap_or_default())
    }

    pub fn secrets(&self, items: Vec<Item>) -> Result<Vec<Vec<u8>>, String> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let args = (items, self.session.clone()).to_variant();
        let secrets = self.call(ROOT, SERVICE, "GetSecrets", args, "(a{o(oayays)})")?.child_value(0);
        // {path: (session, parameters, value, content type)}
        Ok(secrets.iter().filter_map(|e| e.child_value(1).child_value(2).get()).collect())
    }

    pub fn attributes(&self, item: &Item) -> Result<HashMap<String, String>, String> {
        let args = (ITEM, "Attributes").to_variant();
        let value = self.call(item.as_str(), "org.freedesktop.DBus.Properties", "Get", args, "(v)")?;
        value.child_value(0).as_variant().and_then(|v| v.get()).ok_or_else(|| "no attributes".into())
    }

    /// Stores a secret in the default keyring, over one with the same
    /// attributes.
    pub fn store(&self, label: &str, attributes: &[(&str, &str)], secret: &str) -> Result<(), String> {
        let collection = self.default_collection()?;
        let properties = HashMap::from([
            (format!("{ITEM}.Label"), label.to_variant()),
            (format!("{ITEM}.Attributes"), attribute_map(attributes).to_variant()),
        ]);
        let secret = (self.session.clone(), Vec::<u8>::new(), secret.as_bytes().to_vec(), "text/plain; charset=utf8");
        let args = (properties, secret, true).to_variant();
        let reply = self.call(collection.as_str(), COLLECTION, "CreateItem", args, "(oo)")?;
        self.prompted(reply.child_value(1).str())
    }

    pub fn delete(&self, item: &Item) -> Result<(), String> {
        let reply = self.call(item.as_str(), ITEM, "Delete", ().to_variant(), "(o)")?;
        self.prompted(reply.child_value(0).str())
    }

    /// The keyring new secrets go in, open; made when there is none yet.
    fn default_collection(&self) -> Result<Item, String> {
        let read = || -> Result<Item, String> {
            let reply = self.call(ROOT, SERVICE, "ReadAlias", ("default",).to_variant(), "(o)")?;
            reply.child_value(0).get().ok_or_else(|| "ReadAlias: no path".into())
        };
        let mut collection = read()?;
        if collection.as_str() == "/" {
            let properties = HashMap::from([(format!("{COLLECTION}.Label"), "Login".to_variant())]);
            let reply = self.call(ROOT, SERVICE, "CreateCollection", (properties, "default").to_variant(), "(oo)")?;
            self.prompted(reply.child_value(1).str())?;
            collection = read()?;
        }
        if collection.as_str() == "/" || self.unlock(vec![collection.clone()])?.is_empty() {
            return Err("the keyring is locked".into());
        }
        Ok(collection)
    }

    fn prompted(&self, prompt: Option<&str>) -> Result<(), String> {
        match self.prompt(prompt.unwrap_or("/")) {
            Some(false) => Err("the keyring was not opened".into()),
            _ => Ok(()),
        }
    }

    /// Shows a prompt of the keyring's and waits (at most 2 minutes) for
    /// the answer: whether it was confirmed; None when there is none ("/").
    fn prompt(&self, prompt: &str) -> Option<bool> {
        if prompt == "/" {
            return None;
        }
        let answer = std::rc::Rc::new(std::cell::Cell::new(None::<bool>));
        let a = answer.clone();
        let subscription = self.bus.subscribe_to_signal(
            Some(SECRETS),
            Some("org.freedesktop.Secret.Prompt"),
            Some("Completed"),
            Some(prompt),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                // (dismissed, result)
                a.set(Some(!signal.parameters.child_value(0).get::<bool>().unwrap_or(true)));
            },
        );
        let shown = self.call(prompt, "org.freedesktop.Secret.Prompt", "Prompt", ("",).to_variant(), "()").is_ok();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while shown && answer.get().is_none() && std::time::Instant::now() < end {
            if !self.context.iteration(false) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        drop(subscription);
        Some(answer.get() == Some(true))
    }
}

fn attribute_map(attributes: &[(&str, &str)]) -> HashMap<String, String> {
    attributes.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}
