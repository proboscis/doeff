;;; The rules of the dispatch.

(defk lane-occupancy [lanes]
  "Counts the occupied lanes."
  (len (lfor lane lanes :if lane.busy lane)))

(defk capped-occupancy [lanes cap]
  "Caps the lane occupancy."
  (min cap (lane-occupancy lanes)))

(defk dispatch-target [order]
  "Picks the target of an order."
  (open-order-of order))

(defk open-order-of [order]
  "Reads the open order."
  order.open)

(defk wake-moment [now delay]
  "Decides when to wake."
  (+ now delay))

(defk wait-shape [wait]
  "Spells the shape of a wait."
  wait.shape)

(defk load-text [path]
  "Reads the text of a path."
  (.read (open path)))
