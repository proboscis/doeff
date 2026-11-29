;;; Sets aside a share of each cycle's launches for the cleanup cards.

(defk cleanup-quota [share launches credit]
  "Decides how many launches of this cycle go to the cleanup cards."
  (min launches (int (+ credit (* share launches)))))

(defk taken-rooms [rooms models]
  "Takes the rooms the dispatched models used out of the free rooms."
  (tuple (gfor room rooms (- room.free (len models)))))

(defk without-credit [memo]
  "Drops the carried credit from the memo."
  (tuple (gfor entry memo :if (!= entry.name "credit") entry)))

(defk shared-run [strategy input share cards]
  "Calls the strategy with the share of the cleanup cards set aside first."
  (setv memo (without-credit input.memo))
  (setv quota (cleanup-quota share (len input.ready) 0.0))
  (setv rooms (taken-rooms input.rooms cards))
  (strategy memo quota rooms))
