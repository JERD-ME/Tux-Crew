// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Imitates the Bluetooth service, for the test "tools": one adapter, headphones that are paired already, and three devices that are found after a
//! while, of which one refuses to be paired.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;
use std::thread::{park, sleep, spawn};
use std::time::Duration;

use zbus::fdo;
use zbus::message::Header;
use zbus::object_server::{Interface, SignalEmitter};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};
use zbus::{Connection, DBusError, block_on, interface};

use crate::bench::Bench;

const ADAPTER: &str = "/org/bluez/hci0";

/// The devices that are there, by their paths.
static THERE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Who shows the codes: the name on the bus, and the object there.
static AGENT: Mutex<Option<(String, OwnedObjectPath)>> = Mutex::new(None);

#[derive(Debug, DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    AuthenticationFailed(String),
}

type Values = HashMap<String, OwnedValue>;
/// The interfaces of an object, with their properties.
type About = BTreeMap<String, Values>;

async fn values<I: Interface>(bus: &Connection, path: &str) -> Option<(String, Values)> {
    let objects = bus.object_server();
    let found = objects.interface::<_, I>(path).await.ok()?;
    let values = found.get().await.get_all(objects, bus, None, found.signal_emitter()).await.ok()?;
    Some((I::name().to_string(), values))
}

/// The library has such an interface too, but names the objects in any order. The real service begins with the adapter, and bluetoothctl leaves out a
/// device that comes before it.
struct Objects;

#[interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Objects {
    async fn get_managed_objects(&self, #[zbus(connection)] bus: &Connection) -> BTreeMap<ObjectPath<'static>, About> {
        let mut all: BTreeMap<ObjectPath<'static>, About> = BTreeMap::new();
        let there = THERE.lock().unwrap().clone();
        for path in ["/org/bluez", ADAPTER].into_iter().chain(there.iter().map(String::as_str)) {
            all.insert(ObjectPath::try_from(path.to_string()).expect("a path"), about(bus, path).await);
        }
        all
    }
    #[zbus(signal)]
    async fn interfaces_added(tell: &SignalEmitter<'_>, object: ObjectPath<'_>, interfaces: About) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn interfaces_removed(tell: &SignalEmitter<'_>, object: ObjectPath<'_>, interfaces: &[&str]) -> zbus::Result<()>;
}

async fn about(bus: &Connection, path: &str) -> About {
    let all = [
        values::<Agents>(bus, path).await,
        values::<Adapter>(bus, path).await,
        values::<Device>(bus, path).await,
        values::<Battery>(bus, path).await,
    ];
    all.into_iter().flatten().collect()
}

struct Adapter {
    alias: String,
    powered: bool,
    discoverable: bool,
    pairable: bool,
    discovering: bool,
}

#[interface(name = "org.bluez.Adapter1")]
impl Adapter {
    async fn start_discovery(&mut self, #[zbus(connection)] bus: &Connection, #[zbus(signal_emitter)] tell: SignalEmitter<'_>) -> Result<(), Error> {
        self.discovering = true;
        self.discovering_changed(&tell).await?;
        let bus = bus.clone();
        spawn(move || {
            sleep(Duration::from_millis(800));
            for (address, name, icon, signal) in [
                ("AA:BB:CC:00:00:02", "Example Keyboard", "input-keyboard", -50),
                ("AA:BB:CC:00:00:03", "Broken Box", "", -80),
                ("AA:BB:CC:00:00:04", "AA-BB-CC-00-00-04", "", -90),
            ] {
                let device = Device { address, alias: name.into(), icon, signal: Some(signal), ..Device::default() };
                block_on(appear(&bus, device, None)).expect("a new device");
            }
        });
        Ok(())
    }
    async fn stop_discovery(&mut self, #[zbus(signal_emitter)] tell: SignalEmitter<'_>) -> Result<(), Error> {
        self.discovering = false;
        Ok(self.discovering_changed(&tell).await?)
    }
    fn set_discovery_filter(&self, _filter: Values) {}
    async fn remove_device(&self, device: ObjectPath<'_>, #[zbus(connection)] bus: &Connection) -> Result<(), Error> {
        let objects = bus.object_server();
        objects.remove::<Battery, _>(&device).await.ok(); // most have none
        objects.remove::<Device, _>(&device).await?;
        THERE.lock().unwrap().remove(device.as_str());
        Ok(Objects::interfaces_removed(&SignalEmitter::new(bus, "/")?, device, &["org.bluez.Device1", "org.bluez.Battery1"]).await?)
    }

    #[zbus(property)]
    fn address(&self) -> &str {
        "00:11:22:33:44:55"
    }
    #[zbus(property)]
    fn address_type(&self) -> &str {
        "public"
    }
    #[zbus(property)]
    fn name(&self) -> &str {
        "pc"
    }
    #[zbus(property)]
    fn alias(&self) -> &str {
        &self.alias
    }
    #[zbus(property)]
    fn set_alias(&mut self, alias: String) {
        self.alias = alias;
    }
    #[zbus(property)]
    fn class(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn powered(&self) -> bool {
        self.powered
    }
    #[zbus(property)]
    fn set_powered(&mut self, on: bool) {
        self.powered = on;
    }
    #[zbus(property)]
    fn discoverable(&self) -> bool {
        self.discoverable
    }
    #[zbus(property)]
    fn set_discoverable(&mut self, on: bool) {
        self.discoverable = on;
    }
    #[zbus(property)]
    fn discoverable_timeout(&self) -> u32 {
        180
    }
    #[zbus(property)]
    fn pairable(&self) -> bool {
        self.pairable
    }
    #[zbus(property)]
    fn set_pairable(&mut self, on: bool) {
        self.pairable = on;
    }
    #[zbus(property)]
    fn pairable_timeout(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn discovering(&self) -> bool {
        self.discovering
    }
    #[zbus(property, name = "UUIDs")]
    fn uuids(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn modalias(&self) -> &str {
        "usb:v1D6Bp0246d0540"
    }
}

#[derive(Default)]
struct Device {
    address: &'static str,
    alias: String,
    icon: &'static str,
    /// How well it is heard. Only those that were just found say it.
    signal: Option<i16>,
    paired: bool,
    trusted: bool,
    blocked: bool,
    connected: bool,
}

impl Device {
    fn path(&self) -> String {
        format!("{ADAPTER}/dev_{}", self.address.replace(':', "_"))
    }
}

fn unknown<T>() -> fdo::Result<T> {
    Err(fdo::Error::UnknownProperty("It has none.".into()))
}

#[interface(name = "org.bluez.Device1")]
impl Device {
    async fn pair(&mut self, #[zbus(connection)] bus: &Connection, #[zbus(signal_emitter)] tell: SignalEmitter<'_>) -> Result<(), Error> {
        println!("pair {}", self.alias);
        if self.alias.contains("Broken") {
            return Err(Error::AuthenticationFailed("Authentication Failed".into()));
        }
        let agent = AGENT.lock().unwrap().clone();
        if let Some((who, object)) = agent.filter(|_| self.alias.contains("Keyboard")) {
            let code = (ObjectPath::try_from(self.path()).map_err(zbus::Error::from)?, 4711u32, 0u16);
            bus.call_method(Some(who.as_str()), &object, Some("org.bluez.Agent1"), "DisplayPasskey", &code).await?;
        }
        sleep(Duration::from_millis(1200)); // somebody types it
        (self.paired, self.connected) = (true, true);
        self.paired_changed(&tell).await?;
        self.connected_changed(&tell).await?;
        Ok(())
    }
    async fn connect(&mut self, #[zbus(signal_emitter)] tell: SignalEmitter<'_>) -> Result<(), Error> {
        self.connected = true;
        Ok(self.connected_changed(&tell).await?)
    }
    async fn disconnect(&mut self, #[zbus(signal_emitter)] tell: SignalEmitter<'_>) -> Result<(), Error> {
        self.connected = false;
        Ok(self.connected_changed(&tell).await?)
    }

    #[zbus(property)]
    fn address(&self) -> &str {
        self.address
    }
    #[zbus(property)]
    fn address_type(&self) -> &str {
        "public"
    }
    #[zbus(property)]
    fn name(&self) -> fdo::Result<&str> {
        if self.alias == self.address.replace(':', "-") { unknown() } else { Ok(&self.alias) }
    }
    #[zbus(property)]
    fn alias(&self) -> &str {
        &self.alias
    }
    #[zbus(property)]
    fn set_alias(&mut self, alias: String) {
        self.alias = alias;
    }
    #[zbus(property)]
    fn icon(&self) -> &str {
        self.icon
    }
    #[zbus(property, name = "RSSI")]
    fn rssi(&self) -> fdo::Result<i16> {
        self.signal.map_or_else(unknown, Ok)
    }
    #[zbus(property)]
    fn paired(&self) -> bool {
        self.paired
    }
    #[zbus(property)]
    fn bonded(&self) -> bool {
        self.paired
    }
    #[zbus(property)]
    fn trusted(&self) -> bool {
        self.trusted
    }
    #[zbus(property)]
    fn set_trusted(&mut self, on: bool) {
        self.trusted = on;
    }
    #[zbus(property)]
    fn blocked(&self) -> bool {
        self.blocked
    }
    #[zbus(property)]
    fn set_blocked(&mut self, on: bool) {
        self.blocked = on;
    }
    #[zbus(property)]
    fn legacy_pairing(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn connected(&self) -> bool {
        self.connected
    }
    #[zbus(property, name = "UUIDs")]
    fn uuids(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn adapter(&self) -> ObjectPath<'_> {
        ObjectPath::from_static_str_unchecked(ADAPTER)
    }
}

struct Battery(u8);

#[interface(name = "org.bluez.Battery1")]
impl Battery {
    #[zbus(property)]
    fn percentage(&self) -> u8 {
        self.0
    }
}

struct Agents;

#[interface(name = "org.bluez.AgentManager1")]
impl Agents {
    fn register_agent(&self, object: OwnedObjectPath, able: &str, #[zbus(header)] from: Header<'_>) {
        println!("agent {able}");
        *AGENT.lock().unwrap() = from.sender().map(|who| (who.to_string(), object));
    }
    fn unregister_agent(&self, _object: ObjectPath<'_>) {
        *AGENT.lock().unwrap() = None;
    }
    fn request_default_agent(&self, _object: ObjectPath<'_>) {}
}

/// A device that is there already stays as it is.
async fn appear(bus: &Connection, device: Device, battery: Option<u8>) -> zbus::Result<()> {
    let (objects, path) = (bus.object_server(), device.path());
    if !objects.at(path.as_str(), device).await? {
        return Ok(());
    }
    if let Some(full) = battery {
        objects.at(path.as_str(), Battery(full)).await?;
    }
    THERE.lock().unwrap().insert(path.clone());
    Objects::interfaces_added(&SignalEmitter::new(bus, "/")?, ObjectPath::try_from(path.as_str())?, about(bus, &path).await).await
}

async fn serve() -> zbus::Result<()> {
    let adapter = Adapter { alias: "pc".into(), powered: true, discoverable: false, pairable: true, discovering: false };
    let bus =
        zbus::connection::Builder::system()?.serve_at("/", Objects)?.serve_at("/org/bluez", Agents)?.serve_at(ADAPTER, adapter)?.build().await?;
    let phones = Device {
        address: "AA:BB:CC:00:00:01",
        alias: "Head: phones".into(),
        icon: "audio-headset",
        paired: true,
        trusted: true,
        ..Device::default()
    };
    appear(&bus, phones, Some(80)).await?;
    bus.request_name("org.bluez").await?;
    println!("up");
    loop {
        park(); // the library answers in a thread of its own
    }
}

/// Until it is stopped.
pub fn run(b: &mut Bench) {
    let ended = block_on(serve());
    b.expect("the Bluetooth service", ended.is_ok(), ended);
}
