// SPDX-License-Identifier: GPL-3.0-or-later
// Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//! The scene's own part: on foot to the vehicle, in, the drive, and out again.

use std::f32::consts::{PI, TAU};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::super::{Place, Point, Scene, WARMUP, distance};
use super::vehicle::{self, Spawning};
use super::{Native, Natives, PAD_A, PAD_LEFT_SHOULDER, PAD_Y, Pad, Ped, World, cells, read, rendered_camera, vector};

#[path = "traffic.rs"]
mod traffic;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static PAD: Mutex<Option<Pad>> = Mutex::new(None);

pub(super) fn driver_pad() -> Option<Pad> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    *PAD.lock().unwrap_or_else(|e| e.into_inner())
}

fn controls(value: Option<Pad>) {
    *PAD.lock().unwrap_or_else(|e| e.into_inner()) = value;
    ACTIVE.store(value.is_some(), Ordering::Release);
}

const fn f(value: f32) -> u64 {
    value.to_bits() as u64
}

fn call(n: &Natives<'_>, native: Native, args: &[u64], results: usize) -> [u64; 2] {
    let result = n.call(native, &mut cells(args), args.len(), results);
    [result.0[0], result.0[1]]
}

fn flag(n: &Natives<'_>, native: Native, args: &[u64]) -> bool {
    call(n, native, args, 1)[0] & 255 != 0
}

fn density(n: &Natives<'_>, scene: &Scene) {
    for (native, share) in [
        (Native::SetPedDensityThisFrame, scene.people),
        (Native::SetScenarioPedDensityThisFrame, scene.people),
        (Native::SetVehicleDensityThisFrame, scene.vehicles),
        (Native::SetRandomVehicleDensityThisFrame, scene.vehicles),
        (Native::SetParkedVehicleDensityThisFrame, 1.),
    ] {
        call(n, native, &[f(share)], 0);
    }
}

fn velocity(n: &Natives<'_>, [a, b]: Ped, x: f32, y: f32) -> f32 {
    let [xy_before, z] = call(n, Native::GetEntityVelocity, &[a, b, u32::MAX as u64], 2);
    let [xy, _] = vector([x, y, 0.]);
    call(n, Native::SetEntityVelocity, &[a, b, xy, z], 0);
    f32::from_bits(xy_before as u32).hypot(f32::from_bits((xy_before >> 32) as u32))
}

fn turn(radians: f32) -> f32 {
    (radians + PI).rem_euclid(TAU) - PI
}

fn nearby(n: &Natives<'_>, ped: Ped, kind: Native, mut visit: impl FnMut(Ped)) {
    let mut result = cells(&[]);
    let address = result.0.as_mut_ptr() as u64;
    call(n, kind, &[ped[0], ped[1], address], 0);
    let array = result.0[0];
    let mut header = [0u8; 40];
    if !read(array, &mut header) {
        return;
    }
    let count = u64::from_le_bytes(header[16..24].try_into().unwrap());
    if !(1..=512).contains(&count) {
        return;
    }
    let mut buf = [0u8; 16 * 48];
    let data = &mut buf[..16 * count.min(48) as usize];
    if !read(array.saturating_add(40), data) {
        return;
    }
    for item in data.chunks_exact(16) {
        let entity =
            [u64::from_le_bytes(item[..8].try_into().unwrap()), u64::from_le_bytes(item[8..].try_into().unwrap())];
        if entity != ped && entity != [0, 0] && flag(n, Native::DoesEntityExist, &entity) {
            visit(entity);
        }
    }
}

struct Lights {
    next: f32,
    active: Vec<Option<u64>>,
}

impl Lights {
    fn advance(&mut self, n: &Natives<'_>, scene: &Scene, t: f32) {
        if t < self.next {
            return;
        }
        self.next = t + 0.25;
        for (signal, active) in scene.signals.iter().zip(&mut self.active) {
            let seconds = signal.time - t;
            if seconds < -2.5 {
                if let Some(id) = active.take() {
                    call(n, Native::ResetJunction, &[id], 0);
                }
            } else if (seconds < 12. || signal.time < scene.drive_from) && active.is_none() {
                let place = |[x, y]: [f32; 2]| vector([x, y, 2.]);
                let [a, b] = place(signal.center);
                let mut id = 0u64;
                if !flag(n, Native::Junction, &[a, b, (&raw mut id) as u64]) || id == 0 {
                    continue;
                }
                let [a, b] = place(signal.entrance);
                if flag(n, Native::Green, &[id, a, b, ((seconds + 3.) * 1000.) as u64]) {
                    *active = Some(id);
                }
            }
        }
    }
}

#[derive(Default)]
struct Driver {
    speed: f32,
    contact: Option<(f32, f32)>,
}

impl Driver {
    fn steer(&mut self, n: &Natives<'_>, car: Ped, scene: &Scene, t: f32) {
        let (before, after) = drive(n, car, scene, t);
        if t >= scene.seconds {
            return;
        }
        let force = f32::from_bits(call(n, Native::Impact, &car, 1)[0] as u32);
        let loss = self.speed - before;
        self.speed = after;
        if self.contact.is_some_and(|(start, _)| t - start > 0.2) {
            self.contact = None;
        }
        if force > 0. && self.contact.is_none() {
            self.contact = Some((t, 0.));
            tracing::info!(t, force, "benchmark scene: contact");
        }
        let mut lost_speed = loss;
        if let Some((_, accumulated)) = &mut self.contact {
            *accumulated += loss.max(0.);
            lost_speed = *accumulated;
        }
        if lost_speed > 6. || self.contact.is_some() && lost_speed > 4. {
            // Keep the impact in the timing data and flag the drive for review.
            tracing::warn!(t, lost_kmh = lost_speed * 3.6, "benchmark scene: route disturbance");
            self.contact = None;
        }
    }
}

fn drive(n: &Natives<'_>, car: Ped, scene: &Scene, t: f32) -> (f32, f32) {
    let [a, b] = car;
    let (at, target) = (n.coords(car), scene.point(t));
    let [vx, vy] = target.velocity;
    let dx = (target.at[0] - at[0]) * 3.;
    let dy = (target.at[1] - at[1]) * 3.;
    let correction = 1. / (dx.hypot(dy) / 8.).max(1.);
    let [nx, ny] = scene.point(t + 0.12).velocity;
    let heading = f32::from_bits(call(n, Native::GetHeading, &car, 1)[0] as u32);
    // A vehicle that stands keeps its heading.
    let yaw = if nx.hypot(ny) < 0.05 { 0. } else { turn((-nx).atan2(ny) - heading) };
    call(n, Native::SetEntityAngularVelocity, &[a, b, 0, f((yaw * 9.).clamp(-1.6, 1.6))], 0);
    let (x, y) = (vx + dx * correction, vy + dy * correction);
    let before = velocity(n, car, x, y);
    let acceleration = (nx.hypot(ny) - vx.hypot(vy)) / 0.12;
    let standing = vx.hypot(vy) < 0.05 && nx.hypot(ny) < 0.05;
    controls(Some(Pad {
        left_trigger: if standing { 0.5 } else { (-acceleration * 0.085).clamp(0., 0.9) },
        right_trigger: if standing { 0. } else { (0.28 + acceleration * 0.09).clamp(0., 1.) },
        left_x: (-yaw * 2.).clamp(-1., 1.),
        ..Pad::default()
    }));
    (before, x.hypot(y))
}

/// Hands on the stick: the view, the jump and the button at the door.
#[derive(Default)]
struct Hands {
    x: f32,
    y: f32,
    jump: Option<f32>,
    boarding: Option<f32>,
    retrying: bool,
}

impl Hands {
    /// Sprint recoil can move the player almost 3 m back from the door after an ignored press. Retry once, only from
    /// outside the entry area and while the title has not started using the vehicle. Never force a seat change.
    fn recover_boarding(&mut self, scene: &Scene, t: f32, at: Place, using: impl FnOnce() -> bool) {
        if !self.retrying
            && t < scene.board.1
            && self.boarding.is_some_and(|start| t - start >= 0.6)
            && distance(at, scene.door) > 2.2
            && !using()
        {
            self.boarding = None;
            self.retrying = true;
            tracing::info!(t, ?at, "benchmark scene: returning to the door");
        }
    }

    /// One normal entry on the first tick in reach of the door.
    fn enter(&mut self, scene: &Scene, t: f32, at: Place) -> bool {
        if self.boarding.is_none()
            && (scene.board.0..scene.board.1).contains(&t)
            && distance(at, scene.door) <= 1.35
        {
            self.boarding = Some(t);
            tracing::info!(t, ?at, "benchmark scene: getting in");
        }
        self.boarding.is_some_and(|start| t - start < 0.4)
    }

    /// Turns the view to (heading, pitch) and returns the view's heading now.
    fn follow(&mut self, to: Option<(f32, f32)>, dt: f32, forward: [f32; 3], pad: &mut Pad) -> f32 {
        let yaw = (-forward[0]).atan2(forward[1]);
        let pitch = forward[2].clamp(-1., 1.).asin();
        let Some((u, v)) = to else { return yaw };
        let axis = |error: f32, gain: f32| {
            let size = error.abs();
            if size < 0.015 { 0. } else { (0.19 + gain * (size - 0.015)).min(0.94).copysign(error) }
        };
        let alpha = 1. - (-dt * 14.).exp();
        self.x += (axis(turn(yaw - u), 1.4) - self.x) * alpha;
        self.y += (axis(v - pitch, 1.9) - self.y) * alpha;
        (pad.right_x, pad.right_y) = (self.x, self.y);
        yaw
    }
}

fn reset_movement(n: &Natives<'_>, ped: Ped) {
    call(n, Native::ResetMove, &ped, 0);
    call(n, Native::ResetMinMove, &ped, 0);
}

/// Pushes the player toward `to`, as the stick and as a speed: animations alone drift from the clock.
fn go(n: &Natives<'_>, ped: Ped, at: Place, to: Place, running: bool, ahead: Option<[f32; 2]>, yaw: f32, pad: &mut Pad) {
    let (dx, dy) = (to[0] - at[0], to[1] - at[1]);
    let scale = (dx.hypot(dy) / if running { 6. } else { 4.5 }).max(0.35).recip();
    let (mut vx, mut vy) = (dx * scale, dy * scale);
    if let Some([ux, uy]) = ahead {
        // Not slower than 2 m/s until the jump is over, or it would stop short of its obstacle.
        let along = vx * ux + vy * uy;
        if along < 2. {
            vx += (2. - along) * ux;
            vy += (2. - along) * uy;
        }
    }
    let (s, c) = yaw.sin_cos();
    pad.left_x = ((vx * c + vy * s) / 3.).clamp(-1., 1.);
    pad.left_y = ((-vx * s + vy * c) / 3.).clamp(-1., 1.);
    if running {
        let length = pad.left_x.hypot(pad.left_y).max(0.01);
        pad.left_x /= length;
        pad.left_y /= length;
        call(n, Native::MinMove, &[ped[0], ped[1], f(2.1)], 0);
        call(n, Native::SetMoveBlend, &[ped[0], ped[1], f(2.2)], 0);
    }
    velocity(n, ped, vx, vy);
}

/// The direction of a path a moment ahead, or none where it stands still.
fn heading(path: &[(f32, Place)], t: f32) -> Option<[f32; 2]> {
    let (a, b) = (Scene::step(path, t + 0.1), Scene::step(path, t + 0.5));
    let (x, y) = (b[0] - a[0], b[1] - a[1]);
    let length = x.hypot(y);
    (length > 0.2).then(|| [x / length, y / length])
}

fn walk(n: &Natives<'_>, ped: Ped, scene: &Scene, t: f32, at: Place, hands: &mut Hands, dt: f32, forward: [f32; 3]) {
    let mut pad = Pad::default();
    let active = scene.look.get(1).map_or(0., |k| k.0) - 0.3..scene.look.last().map_or(0., |k| k.0) + 0.5;
    let yaw = hands.follow(active.contains(&t).then(|| scene.view(t + 0.27)), dt, forward, &mut pad);
    if let Some(jump) = scene.jump
        && hands.jump.is_none()
        && (at[0] - jump.at[0]) * jump.direction[0] + (at[1] - jump.at[1]) * jump.direction[1] >= 0.
    {
        hands.jump = Some(t);
        tracing::info!(?at, t, "benchmark scene: jump");
    }
    if hands.jump.is_some_and(|start| t - start < 0.23) {
        pad.buttons = PAD_A;
    }
    if hands.enter(scene, t, at) {
        pad.buttons |= PAD_Y;
    }
    if hands.boarding.is_none() && t < scene.board.1 {
        let to = if t >= scene.board.0 { scene.door } else { Scene::step(&scene.walk, t + 0.35) };
        let running = scene.running(t);
        let jumping = scene.jump.is_some() && hands.jump.is_none_or(|start| t - start < 2.4);
        let ahead = if running && jumping { heading(&scene.walk, t) } else { None };
        go(n, ped, at, to, running, ahead, yaw, &mut pad);
    }
    controls(Some(pad));
}

pub(super) enum Step {
    Loading,
    Started,
    Playing(f32),
}

pub(super) struct Run {
    pub(super) scene: &'static Scene,
    ped: Ped,
    waiting: Instant,
    checked: std::collections::HashSet<u64>,
    spawn: Option<(usize, Spawning)>,
    spawn_error: Option<String>,
    waiting_for: Option<&'static str>,
    car: Option<Ped>,
    started: Option<Instant>,
    last: f32,
    next_check: f32,
    settled: Option<Instant>,
    driver: Driver,
    traffic: traffic::Lane,
    hands: Hands,
    lights: Lights,
}

impl Run {
    pub(super) fn prepare(n: &Natives<'_>, scene: &'static Scene) -> Self {
        let ped = n.player();
        let (hour, minute) = scene.clock;
        n.set_clock(hour, minute);
        n.set_weather(vehicle::joaat(scene.weather.as_bytes()));
        n.max_wanted_level(0);
        n.invincible(ped, true);
        n.request_collision(scene.vehicle);
        n.clear_area(scene.vehicle, 4.);
        for step in 1..=35 {
            n.clear_area(scene.point(scene.drive_from + 0.27 * step as f32).at, 2.5);
        }
        controls(Some(Pad::default()));
        Self {
            scene,
            ped,
            waiting: Instant::now(),
            checked: Default::default(),
            spawn: None,
            spawn_error: None,
            waiting_for: None,
            car: None,
            started: None,
            last: -WARMUP,
            next_check: -WARMUP,
            settled: None,
            driver: Driver::default(),
            traffic: traffic::Lane::new(n),
            hands: Hands::default(),
            lights: Lights { next: -WARMUP, active: vec![None; scene.signals.len()] },
        }
    }

    fn spawn_car(&mut self, n: &Natives<'_>) -> Result<(), vehicle::SpawnError> {
        if let Some((thread, task)) = &mut self.spawn {
            if *thread == n.script_thread()
                && let Some(car) = task.poll(n)?
            {
                self.spawn = None;
                self.car = Some(car.0);
                let [a, b] = car.0;
                call(n, Native::LockState, &[a, b, 1], 0);
                call(n, Native::VehicleNeedsKeys, &[a, b, 0], 0);
                call(n, Native::VehicleNeverUnlocks, &[a, b, 0], 0);
                n.invincible(car.0, true);
                tracing::info!(at = ?n.coords(car.0), "benchmark scene: vehicle ready");
            }
        } else if let Ok(program) = vehicle::current_program(n)
            && self.checked.insert(program)
            && let Ok(token) = vehicle::vehicle_task_token(program)
        {
            let s = self.scene;
            let task = vehicle::spawn_vehicle(n, s.model, s.vehicle, s.vehicle_heading, token)?;
            self.spawn = Some((n.script_thread(), task));
        }
        Ok(())
    }

    pub(super) fn needs_script(&mut self, n: &Natives<'_>) -> bool {
        if self.spawn_error.is_some() || self.car.is_some() {
            return false;
        }
        if let Err(e) = self.spawn_car(n) {
            self.spawn_error = Some(e.to_string());
            return false;
        }
        self.car.is_none()
    }

    fn load(&mut self, n: &Natives<'_>) -> Result<Step, String> {
        let resource = if let Some(car) = self.car {
            if let Some(why) = vehicle::scene_wait(n) {
                if why == "the gameplay camera" && self.waiting_for != Some(why) {
                    controls(Some(Pad { left_y: 0.5, ..Default::default() }));
                }
                why
            } else if !flag(n, Native::HasCollisionLoadedAroundEntity, &car) {
                "collision around the vehicle"
            } else {
                let Some(settled) = self.settled else {
                    controls(Some(Pad::default()));
                    self.settled = Some(Instant::now());
                    return Ok(Step::Loading);
                };
                let delay = settled.elapsed().as_secs_f32();
                if (1.35..2.52).contains(&delay) {
                    // Put the weapon away.
                    controls(Some(Pad { buttons: PAD_LEFT_SHOULDER, right_y: 1., ..Default::default() }));
                } else {
                    controls(Some(Pad::default()));
                    let (heading, pitch) = self.scene.view(-WARMUP);
                    n.cam_relative(turn(heading - n.player_heading()), pitch, 0.);
                }
                if delay < 4.5 {
                    return Ok(Step::Loading);
                }
                self.started = Some(Instant::now());
                return Ok(Step::Started);
            }
        } else if self.spawn.is_some() {
            "the vehicle"
        } else {
            "a vehicle script"
        };
        self.settled = None;
        if self.waiting_for != Some(resource) {
            self.waiting_for = Some(resource);
            tracing::info!(resource, "benchmark scene: waiting");
        }
        if self.waiting.elapsed() > Duration::from_secs(30) {
            return Err(format!("timed out waiting for {resource}"));
        }
        Ok(Step::Loading)
    }

    pub(super) fn tick(&mut self, n: &Natives<'_>, playing: bool) -> Result<Step, String> {
        if !playing || n.player() != self.ped {
            return Err("the player left gameplay".into());
        }
        if let Some(error) = self.spawn_error.take() {
            return Err(error);
        }
        let scene = self.scene;
        density(n, scene);
        let (Some(started), Some(car)) = (self.started, self.car) else {
            return self.load(n);
        };
        let elapsed = started.elapsed().as_secs_f32();
        let t = elapsed - WARMUP;
        let at = n.coords(self.ped);
        let last = std::mem::replace(&mut self.last, t);
        let dt = t - last;
        if last >= 0. && dt > 0.15 {
            tracing::info!(t, dt, "benchmark scene: gap between script ticks");
        }
        let [a, b] = self.ped;
        let using = || call(n, Native::GetVehiclePedIsUsing, &[a, b, 0], 2) == car;
        let leave = scene.leave.first().map_or(f32::INFINITY, |p| p.0);
        // The entry animation can put the player at the seat a few ticks before the title says so.
        let depart = scene.drive_from - 0.2;
        self.lights.advance(n, scene, t);
        // From before the player reaches the door: they would get into another vehicle that stopped beside this one.
        self.traffic.reserve(n, self.ped, car, scene, (scene.board.0 - 4., depart, leave.min(scene.seconds)), t);
        if scene.run.iter().any(|&(_, end)| last < end && t >= end) || (last < scene.board.0 && t >= scene.board.0) {
            reset_movement(n, self.ped);
        }
        let target = if t < depart {
            let [_, _, _, forward] = rendered_camera(n).ok_or("no gameplay camera")?;
            if self.hands.boarding.is_none()
                && t < scene.board.1
                && !self.hands.jump.is_some_and(|start| t - start < 2.4)
                && [Native::IsPedJumping, Native::IsVaulting].into_iter().any(|kind| flag(n, kind, &self.ped))
            {
                return Err(format!("the player jumped at {t:.1} s"));
            }
            self.hands.recover_boarding(scene, t, at, using);
            walk(n, self.ped, scene, t, at, &mut self.hands, dt, forward);
            Scene::step(&scene.walk, t)
        } else if t < leave {
            // Only drive after a normal entry, and reject a missed one: a forced entry during the door animation made
            // the title write to a null address.
            if last < scene.drive_from && !using() {
                if t >= scene.drive_from {
                    return Err(format!("missed the driver's seat at {t:.1} s"));
                }
                controls(Some(Pad::default()));
            } else {
                self.driver.steer(n, car, scene, t);
            }
            let Point { at, .. } = scene.point(t);
            at
        } else {
            self.out(n, leave, t, at, dt)?;
            Scene::step(&scene.leave, t)
        };
        if t < scene.seconds && t >= self.next_check {
            self.next_check = t.floor() + 1.;
            let [camera, _, _, forward] = rendered_camera(n).ok_or("no gameplay camera")?;
            let mut around = 0;
            nearby(n, self.ped, Native::NearbyVehicles, |_| around += 1);
            let (in_car, driving) = (using(), (scene.drive_from..leave).contains(&t));
            let distance_m = distance(target, at);
            tracing::info!(t, distance_m, in_car, nearby = around, cleared = self.traffic.cleared.len(), "benchmark scene");
            let valid = at.into_iter().chain(camera).all(|v| v.abs() <= 100_000.)
                && (0.99..=1.01).contains(&distance(forward, [0.; 3]))
                && distance(at, camera) <= 20.
                && vehicle::visible(n, true)
                && (!driving || in_car)
                && (t < leave + 5. || !in_car);
            if !valid {
                return Err(format!("the scene went wrong at {t:.1} s, {distance_m:.0} m from its route"));
            }
            if distance_m > 10. {
                tracing::warn!(t, distance_m, "benchmark scene: route disturbance");
            }
        }
        Ok(Step::Playing(elapsed))
    }

    /// Out of the vehicle, then along the last path.
    fn out(&mut self, n: &Natives<'_>, leave: f32, t: f32, at: Place, dt: f32) -> Result<(), String> {
        let mut pad = Pad::default();
        let [_, _, _, forward] = rendered_camera(n).ok_or("no gameplay camera")?;
        if t < leave + 0.55 {
            pad.left_trigger = 0.5;
        } else if t < leave + 1.0 {
            pad.buttons = PAD_Y;
        } else if t > leave + 3. {
            let path = &self.scene.leave;
            // Look where the path goes, a little down as a player does.
            let view = heading(path, t).map(|[x, y]| ((-x).atan2(y), -0.08));
            let yaw = self.hands.follow(view, dt, forward, &mut pad);
            go(n, self.ped, at, Scene::step(path, t + 0.35), false, None, yaw, &mut pad);
        }
        controls(Some(pad));
        Ok(())
    }

    pub(super) fn release(&mut self, n: &Natives<'_>) {
        controls(None);
        for id in self.lights.active.iter().flatten() {
            call(n, Native::ResetJunction, &[*id], 0);
        }
        let [a, b] = self.ped;
        let present = flag(n, Native::DoesEntityExist, &self.ped);
        if present {
            reset_movement(n, self.ped);
        }
        if let Some(mut car) = self.car
            && flag(n, Native::DoesEntityExist, &car)
        {
            if present && call(n, Native::GetVehiclePedIsUsing, &[a, b, 0], 2) == car {
                call(n, Native::ClearPedTasks, &[a, b, 0, 0], 0);
            }
            n.invincible(car, false);
            call(n, Native::ReleaseEntity, &[(&raw mut car) as u64], 0);
        }
    }
}
