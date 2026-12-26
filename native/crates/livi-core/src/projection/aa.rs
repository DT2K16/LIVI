// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::aa_events::AaHelperEvent;
use livi_core_proto::ids::same_mac;
use livi_core_proto::state::{Lane, LaneGuidance, Repeat};

use super::*;

impl Projection {
    pub(super) fn on_aa(&mut self, ev: AaEvent) {
        match ev {
            AaEvent::Spawned {
                id,
                wired,
                usb_serial,
                ..
            } => {
                self.aa_spawned.insert(id, (wired, usb_serial));
            }
            AaEvent::Connected { id } => {
                let (wired, usb_serial) =
                    self.aa_spawned.get(&id).cloned().unwrap_or((false, None));
                println!(
                    "[core] Android Auto projects over {}",
                    if wired { "usb" } else { "wifi" }
                );
                let ids = Ids {
                    usb_serial: usb_serial.filter(|s| !s.is_empty()),
                    ..Default::default()
                };
                let index = self.upsert(Link::Aa(id), transport(wired), &ids);
                self.auto_activate(index);
                self.ensure_aa_links();
                self.aa_telemetry.hydrate(&self.telemetry_seen, &self.aa);
            }
            AaEvent::HelperConnected => self.push_wired(true),
            AaEvent::Helper(ev) => self.on_aa_helper(ev),
            AaEvent::Device {
                id,
                name,
                model,
                instance_id,
                ip,
            } => {
                self.on_aa_device(id, name, model, instance_id, ip);
            }
            AaEvent::Status { id, status } => {
                let link = Link::Aa(id);
                let ids = match self.sessions.iter().find(|s| s.link == link) {
                    Some(s) => s.device.clone(),
                    None => Ids {
                        ip: opt(&status.ip),
                        ..Default::default()
                    },
                };
                if status.battery_level.is_some() {
                    self.hands_free.battery_precise = true;
                }
                let status = devices::Status {
                    battery_level: status.battery_level.map(f64::from),
                    signal_strength: status.signal_strength.map(f64::from),
                    ..Default::default()
                };
                self.devices.registry.note_status(&ids, &status);
                self.publish();
            }
            AaEvent::Disconnected { id } => {
                self.aa_spawned.remove(&id);
                self.close_by_link(Link::Aa(id));
            }
            AaEvent::Audio {
                id, stream, active, ..
            } => {
                if active && self.is_active(Link::Aa(id)) {
                    self.push_level(cp_kind(AaKind::of(stream)), 0);
                }
                if self.is_active(Link::Aa(id)) {
                    self.activity(|a| a.stream(cp_kind(AaKind::of(stream)), active));
                }
            }
            AaEvent::Duck {
                id,
                level,
                duration_ms,
            } => {
                self.on_duck(Link::Aa(id), level, duration_ms);
            }
            AaEvent::HostUiRequested { id } => {
                println!("[core] Android Auto asks for the car's own UI");
                if self.is_active(Link::Aa(id)) {
                    self.host_ui();
                }
            }
            AaEvent::VideoCodec { .. } => {}
            AaEvent::NowPlaying { id, now_playing } => self.aa_now_playing(id, now_playing),
            AaEvent::Navigation { id, navigation } => self.aa_navigation(id, navigation),
            AaEvent::NavigationImage { id, image } => {
                let link = Link::Aa(id);
                let Some(entry) = self.by_link(link) else {
                    return;
                };
                entry.navigation.image = (!image.is_empty()).then(|| STANDARD.encode(&image));
                if self.is_active(link) {
                    self.publish();
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_aa_helper(&mut self, ev: AaHelperEvent) {
        let given = |v: &str| (!v.is_empty()).then(|| v.to_string());
        match ev {
            AaHelperEvent::Sco { up, .. } => self.call_audio(up),
            AaHelperEvent::Hfp { up, mac } => self
                .hands_free
                .on_link(up, mac.as_deref().filter(|m| !m.is_empty())),
            AaHelperEvent::PhoneBattery { mac, pct } => {
                println!("[core] HFP battery {mac}: ~{pct}%");
                if self.hands_free.battery_precise || mac.is_empty() {
                    return;
                }
                let ids = Ids {
                    bt_mac: Some(mac),
                    ..Default::default()
                };
                let status = devices::Status {
                    battery_level: Some(f64::from(pct)),
                    ..Default::default()
                };
                self.devices.registry.note_status(&ids, &status);
                self.publish();
            }
            AaHelperEvent::AaDevice {
                bt_mac,
                instance_id,
                usb_serial,
            } => {
                if instance_id.is_empty() {
                    return;
                }
                if let Some(mac) = given(&bt_mac) {
                    self.hands_free
                        .bt_by_instance
                        .insert(instance_id.clone(), mac.clone());
                    self.keep_link(&mac);
                }
                if let Some(serial) = given(&usb_serial) {
                    self.hands_free
                        .serial_by_instance
                        .insert(instance_id, serial);
                }
            }
            AaHelperEvent::Input { .. }
            | AaHelperEvent::AaSession { .. }
            | AaHelperEvent::Pairing { .. }
            | AaHelperEvent::PairingDone { .. } => {}
        }
    }

    pub(super) fn on_aa_device(
        &mut self,
        id: AaId,
        name: String,
        model: String,
        instance: String,
        ip: String,
    ) {
        let link = Link::Aa(id);
        let wired = match self.sessions.iter().find(|s| s.link == link) {
            Some(s) => s.transport == Transport::Usb,
            None => self.aa_spawned.get(&id).is_some_and(|(wired, _)| *wired),
        };
        let instance_id = opt(&instance);
        let lookup =
            |by: &HashMap<String, String>| instance_id.as_ref().and_then(|i| by.get(i)).cloned();
        let bt_mac = if wired {
            None
        } else {
            lookup(&self.hands_free.bt_by_instance)
        };
        let usb_serial = self
            .aa_spawned
            .get(&id)
            .and_then(|(_, serial)| serial.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| lookup(&self.hands_free.serial_by_instance));
        let ids = Ids {
            bt_mac,
            usb_serial,
            instance_id,
            ip: opt(&ip),
            ..Default::default()
        };
        let seen = Seen {
            ids: ids.clone(),
            name: opt(&name),
            model: opt(&model),
            protocol: Some(Protocol::Androidauto),
            wired,
        };
        self.devices.registry.note_device(&seen);
        let index = self.upsert(link, transport(wired), &ids);
        self.auto_activate(index);
    }

    pub(super) fn ensure_aa_links(&mut self) {
        let known: Vec<String> = self.hands_free.bt_by_instance.values().cloned().collect();
        if known.is_empty() {
            let _ = self.phone_io.send(Io::FindPhones);
            return;
        }
        for mac in known {
            self.keep_link(&mac);
        }
    }

    pub(super) fn on_back(&mut self, back: Back) {
        let Back::Phones(phones) = back;
        if let [mac] = phones.as_slice() {
            let unnamed: Vec<Option<String>> = self
                .sessions
                .iter()
                .filter(|s| matches!(s.link, Link::Aa(_)) && s.device.bt_mac.is_none())
                .map(|s| s.device.instance_id.clone())
                .collect();
            for instance in unnamed {
                if self.another_phone_has(mac, instance.as_deref()) {
                    println!("[core] {mac} belongs to another phone, not taken for android auto");
                    continue;
                }
                if let Some(instance) = &instance {
                    self.hands_free
                        .bt_by_instance
                        .insert(instance.clone(), mac.clone());
                }
                let ids = Ids {
                    bt_mac: Some(mac.clone()),
                    instance_id: instance,
                    ..Default::default()
                };
                let seen = Seen {
                    ids,
                    protocol: Some(Protocol::Androidauto),
                    ..Default::default()
                };
                self.devices.registry.note_device(&seen);
            }
            self.publish();
        }
        for mac in phones {
            self.keep_link(&mac);
        }
    }

    fn another_phone_has(&self, mac: &str, instance: Option<&str>) -> bool {
        let has = |m: Option<&str>| m.is_some_and(|m| same_mac(m, mac));
        self.sessions
            .iter()
            .any(|s| has(s.device.bt_mac.as_deref()))
            || self.devices.registry.entries().iter().any(|e| {
                has(e.bt_mac())
                    && (e.view_protocol() == Some(Protocol::Carplay)
                        || matches!(
                            (e.ids().instance_id.as_deref(), instance),
                            (Some(a), Some(b)) if a != b
                        ))
            })
    }

    pub(super) fn keep_link(&mut self, mac: &str) {
        if self.hands_free.keep(mac) {
            self.check_link(&mac.to_lowercase());
        }
    }

    pub(super) fn keep_links(&mut self) {
        for mac in self.hands_free.kept() {
            self.check_link(&mac);
        }
    }

    pub(super) fn check_link(&mut self, mac: &str) {
        let wanted = self
            .hands_free
            .bt_by_instance
            .values()
            .any(|m| m.eq_ignore_ascii_case(mac))
            || self.sessions.iter().any(|s| matches!(s.link, Link::Aa(_)));
        if let Some(io) = self
            .hands_free
            .check(mac, wanted, tokio::time::Instant::now())
        {
            let _ = self.phone_io.send(io);
        }
    }

    pub(super) fn aa_now_playing(&mut self, id: AaId, from: AaNowPlaying) {
        let link = Link::Aa(id);
        let Some(entry) = self.by_link(link) else {
            return;
        };
        NowPlayingPatch {
            title: from.title,
            artist: from.artist,
            album: from.album,
            app: from.app,
            app_bundle: None,
            duration_ms: from.duration_ms.map(|ms| ms as f64),
            elapsed_ms: from.elapsed_ms.map(|ms| ms as f64),
            playing: from.playing,
            artwork: from.artwork.map(|art| STANDARD.encode(art)),
            shuffle: from.shuffle,
            repeat: repeat(from.repeat, from.repeat_one),
        }
        .apply_to(&mut entry.now_playing);
        if self.is_active(link) {
            self.publish();
        }
    }

    pub(super) fn aa_navigation(&mut self, id: AaId, from: AaNavigation) {
        let link = Link::Aa(id);
        let Some(entry) = self.by_link(link) else {
            return;
        };
        let image = entry.navigation.image.take();
        entry.navigation = if from.active == Some(false) {
            Navigation {
                active: Some(false),
                ..Default::default()
            }
        } else {
            Navigation {
                active: from.active,
                road_name: from.road_name,
                after_road_name: from.after_road_name.filter(|r| !r.is_empty()),
                lane_guidance: lane_guidance(from.lanes.as_deref().unwrap_or_default()),
                lane_guidance_index: from.lanes.as_deref().filter(|l| !l.is_empty()).map(|_| 0),
                lane_guidance_shown: from.lanes.as_deref().filter(|l| !l.is_empty()).map(|_| true),
                destination_name: from.destination_name,
                time_to_destination: from.time_to_destination.map(f64::from),
                distance_to_destination: from.distance_to_destination.map(f64::from),
                remain_distance: from.remain_distance.map(f64::from),
                maneuver_type: from.maneuver_type.map(|m| m as u32),
                turn_side: from.turn_side.map(|s| s as u32),
                turn_angle: from.turn_angle.and_then(|a| i32::try_from(a).ok()),
                eta_text: from.eta,
                app_name: from.app_name,
                image,
                ..Default::default()
            }
        };
        if self.is_active(link) {
            self.publish();
        }
    }
}

/// Arrow angle for a lane direction from the phone: 0 is straight, positive turns right.
fn lane_angle(shape: u32) -> Option<i32> {
    match shape {
        1 => Some(0),
        2 => Some(-45),
        3 => Some(45),
        4 => Some(-90),
        5 => Some(90),
        6 => Some(-135),
        7 => Some(135),
        8 => Some(-180),
        9 => Some(180),
        _ => None,
    }
}

fn lane_guidance(lanes: &[Vec<(u32, bool)>]) -> Vec<LaneGuidance> {
    if lanes.is_empty() {
        return Vec::new();
    }
    let lanes = lanes
        .iter()
        .enumerate()
        .map(|(index, directions)| Lane {
            index: index as u32,
            status: None,
            angles: directions
                .iter()
                .filter_map(|(shape, _)| lane_angle(*shape))
                .collect(),
            highlight_angle: directions
                .iter()
                .find(|(_, recommended)| *recommended)
                .and_then(|(shape, _)| lane_angle(*shape)),
        })
        .collect();
    vec![LaneGuidance {
        index: 0,
        description: None,
        lanes,
    }]
}

fn repeat(all: Option<bool>, one: Option<bool>) -> Option<Repeat> {
    match (all, one) {
        (_, Some(true)) => Some(Repeat::One),
        (Some(true), _) => Some(Repeat::All),
        (None, None) => None,
        _ => Some(Repeat::Off),
    }
}

#[cfg(test)]
mod lane_tests {
    use super::*;

    #[test]
    fn directions_become_arrow_angles() {
        let expected = [
            (1, 0),
            (2, -45),
            (3, 45),
            (4, -90),
            (5, 90),
            (6, -135),
            (7, 135),
            (8, -180),
            (9, 180),
        ];
        for (shape, angle) in expected {
            assert_eq!(lane_angle(shape), Some(angle), "shape {shape}");
        }
        assert_eq!(lane_angle(0), None);
        assert_eq!(lane_angle(10), None);
    }

    #[test]
    fn lanes_keep_their_order_and_highlight_the_recommended_arrow() {
        assert!(lane_guidance(&[]).is_empty());
        let guidance = lane_guidance(&[vec![(1, false), (5, true)], vec![(1, true)], vec![(0, true)]]);
        assert_eq!(guidance.len(), 1);
        let lanes = &guidance[0].lanes;
        assert_eq!(lanes.len(), 3);
        assert_eq!((lanes[0].angles.clone(), lanes[0].highlight_angle), (vec![0, 90], Some(90)));
        assert_eq!((lanes[1].angles.clone(), lanes[1].highlight_angle), (vec![0], Some(0)));
        // An unknown direction is left out instead of drawn wrongly.
        assert_eq!((lanes[2].angles.clone(), lanes[2].highlight_angle), (vec![], None));
        assert_eq!(lanes[1].index, 1);
    }
}
