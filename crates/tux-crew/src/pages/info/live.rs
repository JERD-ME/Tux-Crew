// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The live values: temperatures, fans, clocks and loads, with the lowest and highest of each.

use crew::hwinfo::Sensor;
use crew::tr;
use crew::words::tr as say;
use egui::Ui;

use crate::look::worn;
use crate::table::{Cell, Column, Line, Table};

/// With one line for each thread or core, so they are closed at first.
const LONG_GROUPS: [&str; 2] = ["Processor load", "Processor clocks"];

struct Value {
    /// As the sensor calls itself.
    key: String,
    name: String,
    /// Now, lowest, highest and the limits.
    texts: [String; 4],
}

struct Group {
    key: String,
    name: String,
    open: bool,
    values: Vec<Value>,
}

/// The keys of a group, and of one of its values.
type Chosen = (String, Option<String>);

#[derive(Default)]
pub struct Live {
    groups: Vec<Group>,
    /// What can be seen of them: a group, or a value of it.
    lines: Vec<(usize, Option<usize>)>,
    chosen: Option<Chosen>,
}

impl Live {
    /// What was there before and isn't any more stays in the list, and says so.
    pub fn take(&mut self, found: &[Sensor]) {
        let before = std::mem::take(&mut self.groups);
        for sensor in found {
            if self.groups.last().is_none_or(|g| g.key != sensor.group) {
                let open = before.iter().find(|g| g.key == sensor.group).map_or(!LONG_GROUPS.contains(&sensor.group.as_str()), |g| g.open);
                self.groups.push(Group { key: sensor.group.clone(), name: say(&sensor.group, &[]), open, values: vec![] });
            }
            let texts = [sensor.show(sensor.value), sensor.show(sensor.low), sensor.show(sensor.high), say(&sensor.note, &[])];
            if let Some(group) = self.groups.last_mut() {
                group.values.push(Value { key: sensor.name.clone(), name: say(&sensor.name, &[]), texts });
            }
        }
        for old in before {
            let at = self.groups.iter().position(|g| g.key == old.key).unwrap_or_else(|| {
                self.groups.push(Group { key: old.key, name: old.name, open: old.open, values: vec![] });
                self.groups.len() - 1
            });
            let there = &mut self.groups[at].values;
            for value in old.values {
                if there.iter().all(|v| v.key != value.key) {
                    let [_, _, _, limits] = value.texts;
                    there.push(Value { texts: [tr!("gone"), String::new(), String::new(), limits], ..value });
                }
            }
        }
        self.arrange();
    }

    fn arrange(&mut self) {
        let open = |(n, group): (usize, &Group)| {
            let inside = if group.open { group.values.len() } else { 0 };
            std::iter::once((n, None)).chain((0..inside).map(move |m| (n, Some(m))))
        };
        self.lines = self.groups.iter().enumerate().flat_map(open).collect();
    }

    fn key(&self, n: usize) -> Option<Chosen> {
        let (group, value) = self.lines.get(n)?;
        let group = self.groups.get(*group)?;
        Some((group.key.clone(), value.and_then(|v| group.values.get(v)).map(|v| v.key.clone())))
    }

    /// With tabs, so that a table takes it apart. A group with all that is in it.
    fn copied(&self, n: usize) -> String {
        let Some((group, value)) = self.lines.get(n).and_then(|(g, v)| Some((self.groups.get(*g)?, v))) else { return String::new() };
        let line = |v: &Value| std::iter::once(&v.name).chain(&v.texts).filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join("\t");
        match value {
            Some(at) => group.values.get(*at).map(line).unwrap_or_default(),
            None => std::iter::once(group.name.clone()).chain(group.values.iter().map(line)).collect::<Vec<_>>().join("\n"),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, name: &str) {
        let look = worn(ui);
        let names = [tr!("Sensor"), tr!("Now"), tr!("Lowest"), tr!("Highest"), tr!("Limits")];
        let [sensor, now, low, high, limits] = &names;
        // in a narrow page the name and the value now are in view, and the rest is beside them
        let points = |wide: f32| wide / look.px(100.0) * 100.0; // as the table counts them
        let measure = |words: &str| ui.painter().layout_no_wrap(words.into(), look.font(), look.shades.fg).size().x;
        let values = self.groups.iter().flat_map(|g| &g.values).flat_map(|v| &v.texts[..3]).map(|text| measure(text));
        let number = points(values.fold(measure("8,888 MHz"), f32::max) + look.px(17.0)).ceil();
        let room = points(ui.available_width() - ui.spacing().scroll.allocated_width() - 4.0);
        let columns = [
            Column::rest(sensor, if room < 400.0 { (room - number).max(110.0) } else { 180.0 }),
            Column::new(now, number).right(),
            Column::new(low, number).right(),
            Column::new(high, number).right(),
            Column::rest(limits, 110.0),
        ];
        let chosen = self.chosen.as_ref().and_then(|key| (0..self.lines.len()).find(|n| self.key(*n).as_ref() == Some(key)));
        let line = |n: usize| match self.lines[n] {
            (group, None) => Line { open: Some(self.groups[group].open), ..Line::default() },
            _ => Line { depth: 1, ..Line::default() },
        };
        let copied = |n: usize| self.copied(n);
        let table = Table::new(name, &columns, self.lines.len(), chosen).lines(&line).copied_as(&copied);
        let touched = table.show(ui, |n, column| {
            let (group, value) = self.lines[n];
            let group = &self.groups[group];
            match value.map(|v| &group.values[v]) {
                None if chosen == Some(n) => Cell::new(&group.name).whole(),
                None => Cell::new(&group.name).shade(look.shades.fg).whole(),
                Some(value) => match column.checked_sub(1) {
                    None => Cell::new(&value.name).dim(),
                    Some(at) => Cell::new(&value.texts[at]),
                },
            }
        });
        if let Some(n) = touched.chosen {
            self.chosen = self.key(n);
        }
        if let Some((n, open)) =
            touched.turned.or(touched.entered.filter(|n| self.lines[*n].1.is_none()).map(|n| (n, !self.groups[self.lines[n].0].open)))
        {
            self.groups[self.lines[n].0].open = open;
            self.arrange();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sensors(all: &[(&str, &str, f64)]) -> Vec<Sensor> {
        all.iter().map(|(group, name, value)| Sensor::new(*group, *name, *value, "°C")).collect()
    }

    fn shown(live: &Live) -> Vec<String> {
        (0..live.lines.len()).map(|n| live.copied(n).lines().next().unwrap_or_default().replace('\t', " ")).collect()
    }

    #[test]
    fn what_is_gone_says_so_and_comes_back() {
        let mut live = Live::default();
        let all = sensors(&[("Processor", "Load", 3.0), ("Processor", "Heat", 40.0), ("Drive", "Heat", 30.0)]);
        live.take(&all);
        let first = shown(&live);
        assert_eq!(first, ["Processor", "Load 3.0 °C 3.0 °C 3.0 °C", "Heat 40.0 °C 40.0 °C 40.0 °C", "Drive", "Heat 30.0 °C 30.0 °C 30.0 °C"]);
        live.take(&all[1..2]);
        assert_eq!(shown(&live), ["Processor", "Heat 40.0 °C 40.0 °C 40.0 °C", "Load gone", "Drive", "Heat gone"]);
        live.take(&all);
        assert_eq!(shown(&live), first);
    }

    #[test]
    fn long_groups_are_closed_until_somebody_opens_them() {
        let mut live = Live::default();
        let all = sensors(&[("Processor", "Load", 3.0), ("Processor load", "Thread 0", 1.0), ("Processor load", "Thread 1", 2.0)]);
        live.take(&all);
        assert_eq!(live.lines.len(), 3);
        live.groups[1].open = true;
        live.take(&all);
        assert_eq!(live.lines.len(), 5, "and it stays open");
        assert_eq!(live.copied(2).lines().count(), 3, "a group is copied with all that is in it");
    }
}
