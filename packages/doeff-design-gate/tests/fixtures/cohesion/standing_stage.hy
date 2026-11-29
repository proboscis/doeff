;;; The standing stage of the patrol.

(defrecord StandingState
  "The state the standing stage carries across cycles."
  (#^ str plan)
  (#^ tuple openings)
  (#^ tuple milestones)
  (#^ tuple rows)
  (#^ tuple seen)
  (#^ int read-at))

(defk inputs-of [state]
  "Reads the openings of the state."
  {:pre [(: state StandingState)]}
  state.openings)

(defk opening-count [state]
  "Counts the openings of the state."
  {:pre [(: state StandingState)]}
  (len state.openings))

(defk milestone-seen [state name]
  "Reads the last reading of a milestone."
  {:pre [(: state StandingState)]}
  (get state.milestones name))

(defk milestone-count [state]
  "Counts the milestones of the state."
  {:pre [(: state StandingState)]}
  (len state.milestones))

(defk row-named [state key]
  "Reads the row of a key."
  {:pre [(: state StandingState)]}
  (get state.rows key))

(defk row-count [state]
  "Counts the rows of the state."
  {:pre [(: state StandingState)]}
  (len state.rows))

(defk seen-count [state]
  "Counts the checks seen."
  {:pre [(: state StandingState)]}
  (len state.seen))
