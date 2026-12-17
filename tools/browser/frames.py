"""Match each submitted page frame to its release and presentation feedback."""


def read_trace(path, until, *, through=None):
    # The compositor can release a buffer before it reports the first
    # appearance of that picture. Match both events by use, even when
    # a later frame already occupies the same storage.
    rows, feedback = [], []
    held, waiting = {}, {}
    partial = ""
    with path.open() as stream:
        def complete():
            nonlocal partial
            lines = (partial + stream.read()).split("\n")
            partial = lines.pop()
            for line in lines:
                at, phase, storage, ticket, lost = line.split(",")
                if int(lost):
                    raise RuntimeError("Frame trace was incomplete")
                event = (int(at) * 1e-9, phase, int(storage), int(ticket))
                if phase in ("no-feedback", "unknown-clock"):
                    raise RuntimeError(f"Cannot time the display of frame {ticket} ({phase})")
                if phase in ("presented", "hardware", "discarded"):
                    if waiting.pop(ticket, None) != storage:
                        raise RuntimeError(f"Unexpected display event for frame {ticket}")
                    feedback.append(event)
                    continue
                if phase == "received":
                    if ticket in held:
                        raise RuntimeError(f"Repeated frame {ticket}")
                    held[ticket] = storage
                elif phase == "submitted":
                    if held.get(ticket) != storage or ticket in waiting:
                        raise RuntimeError(f"Invalid submission of frame {ticket}")
                    waiting[ticket] = storage
                elif phase == "released" and held.pop(ticket, None) != storage:
                    raise RuntimeError(f"Unexpected release of frame {ticket}")
                rows.append(event)
            if not feedback or held or waiting or partial:
                return False
            return through is None or any(at >= through and phase == "received" for at, phase, _, _ in reversed(rows))

        try:
            until(complete)
        except TimeoutError:
            raise RuntimeError(f"Missing {len(held)} releases and {len(waiting)} display events") from None
    if not any(phase != "discarded" for _, phase, _, _ in feedback):
        raise RuntimeError("The compositor discarded every page frame")
    return rows, feedback
