use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Target {
    window: u32,
    proxy: u32,
    version: u32,
}

impl Target {
    pub(super) fn at(window: u32, conn: &XCBConnection, atoms: &XcbAtoms) -> Option<Self> {
        let property = |window, atom, kind: AtomEnum| {
            conn.get_property(false, window, atom, kind, 0, 1)
                .ok()?
                .reply()
                .ok()?
                .value32()?
                .next()
        };
        let proxy = property(window, atoms.XdndProxy, AtomEnum::WINDOW)
            .filter(|id| property(*id, atoms.XdndProxy, AtomEnum::WINDOW) == Some(*id))
            .unwrap_or(window);
        let version = property(proxy, atoms.XdndAware, AtomEnum::ATOM)?;
        (version >= 3).then_some(Self {
            window,
            proxy,
            version: version.min(5),
        })
    }
}

pub(super) struct Source {
    conn: Rc<XCBConnection>,
    atoms: XcbAtoms,
    pub(super) origin: u32,
    paths: crate::FileDragPaths,
    target: Option<Target>,
    acquired: Option<u32>,
    awaiting_status: bool,
    accepted: bool,
    queued_position: Option<(u32, u32)>,
    released: Option<u32>,
    submitted: bool,
}

impl Source {
    pub(super) fn new(state: &X11ClientState, origin: u32, paths: crate::FileDragPaths) -> Self {
        Self {
            conn: state.xcb_connection.clone(),
            atoms: state.atoms,
            origin,
            paths,
            target: None,
            acquired: None,
            awaiting_status: false,
            accepted: false,
            queued_position: None,
            released: None,
            submitted: false,
        }
    }

    fn send(&self, atom: u32, tail: [u32; 4]) {
        if let Some(target) = self.target {
            let [a, b, c, d] = tail;
            let msg = ClientMessageEvent::new(32, target.window, atom, [self.origin, a, b, c, d]);
            let _ = self
                .conn
                .send_event(false, target.proxy, EventMask::NO_EVENT, msg);
            self.conn.flush().log_err();
        }
    }

    pub(super) fn motion(&mut self, target: Option<Target>, x: i16, y: i16, time: u32) {
        if target != self.target {
            self.send(self.atoms.XdndLeave, [0; 4]);
            self.target = target;
            self.awaiting_status = false;
            self.queued_position = None;
            self.accepted = false;
            if let Some(target) = target {
                if self.acquired.is_none() {
                    let _ =
                        self.conn
                            .set_selection_owner(self.origin, self.atoms.XdndSelection, time);
                    self.acquired = Some(time);
                }
                self.send(
                    self.atoms.XdndEnter,
                    [target.version << 24, self.atoms.TextUriList, 0, 0],
                );
            }
        }
        if target.is_some() {
            let xy = (u32::from(x as u16) << 16) | u32::from(y as u16);
            if self.awaiting_status {
                self.queued_position = Some((xy, time));
            } else {
                self.position(xy, time);
            }
        }
    }

    fn position(&mut self, xy: u32, time: u32) {
        self.send(
            self.atoms.XdndPosition,
            [0, xy, time, self.atoms.XdndActionCopy],
        );
        self.awaiting_status = true;
    }

    pub(super) fn release(&mut self, time: u32) -> bool {
        self.released = Some(time);
        if self.target.is_none() {
            return false;
        }
        if self.awaiting_status {
            return true;
        }
        if self.accepted {
            self.send(self.atoms.XdndDrop, [0, time, 0, 0]);
            self.submitted = true;
        }
        self.submitted
    }

    pub(super) fn response(&mut self, event: &ClientMessageEvent) -> bool {
        let [from, flags, _, _, action] = event.data.as_data32();
        if event.window != self.origin || !self.target.is_some_and(|t| t.window == from) {
            return true;
        }
        if event.type_ == self.atoms.XdndFinished {
            return !self.submitted;
        }
        if self.awaiting_status {
            self.awaiting_status = false;
            self.accepted = flags & 1 != 0 && action == self.atoms.XdndActionCopy;
            if let Some((xy, time)) = self.queued_position.take() {
                self.position(xy, time);
            } else if let Some(time) = self.released {
                return self.release(time);
            }
        }
        true
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if !self.submitted {
            self.send(self.atoms.XdndLeave, [0; 4]);
        }
        if let Some(time) = self.acquired {
            // The X server ignores this timestamp if a newer drag has taken the selection.
            let _ = self
                .conn
                .set_selection_owner(x11rb::NONE, self.atoms.XdndSelection, time);
            self.conn.flush().log_err();
        }
    }
}

pub(super) fn release(client: &X11Client, state: &mut X11ClientState, time: u32) {
    let Some(source) = &mut state.file_drag else {
        return;
    };
    if !source.release(time) {
        state.file_drag.take();
    } else if !source.submitted {
        let weak = Rc::downgrade(&client.0);
        let timeout = state
            .common
            .background_executor
            .timer(Duration::from_secs(30));
        state
            .common
            .foreground_executor
            .spawn(async move {
                timeout.await;
                if let Some(client) = weak.upgrade() {
                    let mut state = client.borrow_mut();
                    if state
                        .file_drag
                        .as_ref()
                        .is_some_and(|s| s.released == Some(time) && !s.submitted)
                    {
                        state.file_drag.take();
                    }
                }
            })
            .detach();
    }
}

pub(super) fn selection_request(state: &X11ClientState, request: xproto::SelectionRequestEvent) {
    let conn = state.xcb_connection.clone();
    let atoms = state.atoms;
    let paths = state
        .file_drag
        .as_ref()
        .filter(|s| {
            s.origin == request.owner
                && s.acquired.is_some_and(|since| {
                    request.time == 0 || request.time.wrapping_sub(since) < 1 << 31
                })
        })
        .map(|s| s.paths.clone());
    let background = state.common.background_executor.clone();
    state
        .common
        .foreground_executor
        .spawn(async move {
            let property = if request.property == x11rb::NONE {
                request.target
            } else {
                request.property
            };
            let mut delivered = false;
            if let Some(paths) = paths {
                if request.target == atoms.TARGETS {
                    delivered = conn
                        .change_property32(
                            xproto::PropMode::REPLACE,
                            request.requestor,
                            property,
                            AtomEnum::ATOM,
                            &[atoms.TARGETS, atoms.TextUriList],
                        )
                        .is_ok();
                } else if request.target == atoms.TextUriList {
                    let bytes = background
                        .spawn(async move {
                            let mut data = String::new();
                            for path in paths() {
                                if let Ok(uri) = Url::from_file_path(path) {
                                    data.push_str(uri.as_str());
                                    data.push_str("\r\n");
                                }
                            }
                            data
                        })
                        .await;
                    delivered = !bytes.is_empty()
                        && conn
                            .change_property8(
                                xproto::PropMode::REPLACE,
                                request.requestor,
                                property,
                                atoms.TextUriList,
                                bytes.as_bytes(),
                            )
                            .is_ok();
                }
            }
            let reply = xproto::SelectionNotifyEvent {
                response_type: xproto::SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property: if delivered { property } else { x11rb::NONE },
            };
            let _ = conn.send_event(false, request.requestor, EventMask::NO_EVENT, reply);
            conn.flush().log_err();
        })
        .detach();
}
