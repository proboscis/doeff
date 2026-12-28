(require doeff-hy.macros [val])
(require doeff-hy.record [defrecord defenum])
(import collections.abc [Mapping])
(import dataclasses [dataclass])
(import enum [StrEnum])
(import functools [cached-property])
(import doeff [EffectBase])


(val _HTTP-METHODS (frozenset ["GET" "POST" "PUT" "PATCH" "DELETE" "HEAD" "OPTIONS"]))


(defrecord HttpPhases
  "The phases of one exchange, timed when the request set trace-phases — where the seconds of a
   request went on the caller's side. new-connection = a connection was made for this request (False = a kept connection was
   reused) · connect-seconds = making it (name lookup and TCP — 0 when reused) · acquire-seconds = from handing the request to
   the client to the first byte written, without connect-seconds (waiting for the pool and the client's own steps) ·
   send-seconds = writing the head and the body · wait-seconds = from the body written to the answer's head read (the server's
   queue and work, the network both ways, and the caller's event loop noticing the answer) · receive-seconds = reading the
   answer's body. Plain data -- not an effect."
  {:check [(all (gfor seconds #(connect-seconds acquire-seconds send-seconds wait-seconds receive-seconds) (>= seconds 0.0)))]}
  (#^ bool new-connection)
  (#^ float connect-seconds)
  (#^ float acquire-seconds)
  (#^ float send-seconds)
  (#^ float wait-seconds)
  (#^ float receive-seconds))


(defclass HttpResponse []
  "Result of HttpRequest. Plain data -- not an effect. phases = the exchange's timed phases when the request set trace-phases
   (None otherwise). text = the body as a str: the one given, or, when None was given, content decoded with encoding the first
   time it is read — a binary body that nobody reads as text is never copied into a str."
  (#^ int status)
  (#^ (get dict #(str str)) headers)
  (#^ bytes content)
  (#^ str url)
  (#^ float elapsed-seconds)
  (#^ (| HttpPhases None) phases)
  (#^ str encoding)

  (defn #^ None __init__ [self #^ int status #^ (get dict #(str str)) headers #^ bytes content #^ (| str None) text #^ str url
                          #^ float elapsed-seconds * #^ (| HttpPhases None) [phases None] #^ str [encoding "utf-8"]]
    (setv self.status status
          self.headers headers
          self.content content
          self.url url
          self.elapsed-seconds elapsed-seconds
          self.phases phases
          self.encoding encoding)
    (when (is-not text None)
      (setv self.text text)))

  (defn [cached-property] #^ str text [self]
    "The body decoded with encoding (undecodable bytes become the replacement character), kept after the first read."
    (.decode self.content self.encoding :errors "replace"))

  (defn #^ None raise-for-status [self]
    (when (>= self.status 400)
      (raise (HttpError self.status self.url (cut self.text 0 500))))))


(defclass HttpError [Exception]
  "Raised by HttpResponse.raise_for_status for HTTP error statuses."
  (#^ int status)
  (#^ str url)
  (#^ str body-snippet)

  (defn #^ None __init__ [self #^ int status #^ str url #^ str body-snippet]
    (.__init__ (super) (+ "HTTP " (str status) " " url ": " body-snippet))
    (setv self.status status
          self.url url
          self.body-snippet body-snippet)))


;; Why no response ever arrived, as a closed set. The HTTP handler maps the transport error's class — never
;; its name or text — to one of these: TIMED-OUT = a time limit ran out after the connection was made, or while waiting for a
;; pooled connection (reading, writing — the request may have reached the server) · CONNECT-FAILED = no connection was made
;; (refused, DNS, TLS handshake, or the connect time limit ran out — the request never reached the server, so a caller may resend
;; it elsewhere) · OTHER = the rest (the connection dropped
;; mid-exchange, a protocol error …).
(defenum HttpFailureKind TIMED-OUT CONNECT-FAILED OTHER)
(setv HttpFailureKind.__doc__ "Why an HTTP request got no response (HttpFailed.kind): TIMED-OUT = a time limit ran out after
   the connection was made · CONNECT-FAILED = no connection was made, so the request never reached the server · OTHER = the rest.")


(defrecord HttpFailed
  "No response ever arrived (connection refused, timeout, TLS failure …) — answered instead of raising when the request
   set failures-as-values. Plain data -- not an effect. url = the request's URL; kind = why, as HttpFailureKind (branch on
   this); detail = the transport error's class and text, for people and logs (do not branch on it). kind has no default:
   a maker that forgot it must fail, not read as \"not a timeout\"."
  (#^ str url)
  (#^ str detail)
  (#^ HttpFailureKind kind))


;; The answer type (ADR-DOE-API-001 R2) is the sum HttpResponse | HttpFailed -- HttpFailed is answered only under failures-as-values (otherwise an exception).
(defclass HttpRequest [(get EffectBase (| HttpResponse HttpFailed))]
  "HTTP request effect: dispatch a generic HTTP call.

   yield HttpRequest(method=\"GET\", url=\"https://...\") -> HttpResponse

   failures-as-values = True asks the handler to answer HttpFailed (instead of raising the transport's exception) when no
   response ever arrived — so a caller can read the failure as a value without importing the transport library.

   log-each-request = True asks the handler to slog one \"http_request\" line per attempt (method, url, status, elapsed).
   Off by default: a caller that polls (a node agent that PATCHes every minute) should not add a log line per request.

   connect-timeout-seconds = a shorter limit for making the connection only (None = timeout-seconds covers every phase). A caller that
   can send the request elsewhere when no connection was made (CONNECT-FAILED) sets it short, so an address that drops the handshake
   is given up quickly while a slow answer still has timeout-seconds (#2337).

   trace-phases = True asks the handler to time the exchange's phases (HttpPhases on the response's phases — whether a new
   connection was made, and the seconds to connect, send, wait for the answer's head and read its body). Off by default: a
   caller that does not read them pays nothing.

   params and body are handed to the outside HTTP as they are (a query mapping; bytes / str sent as they are; a mapping sent as JSON),
   so their values are any value the outside accepts: the boundary type is `Mapping[str, object]` — covariant in the value, so
   a caller's `dict[str, str]` or `dict[str, Any]` is accepted (`dict[str, object]` is invariant and was not; `Any` is a type escape).
   A mapping that is not a dict is kept as a dict (the handlers and the fixture key read a dict; a dict is kept as it is)."

  (defn #^ None __init__ [self #^ str method #^ str url *
                          #^ (| (get dict #(str str)) None) [headers None]
                          #^ (| (get Mapping #(str object)) None) [params None]
                          #^ (| bytes str (get Mapping #(str object)) None) [body None]
                          #^ float [timeout-seconds 30.0] #^ int [max-retries 3] #^ bool [follow-redirects True]
                          #^ bool [failures-as-values False] #^ bool [log-each-request False]
                          #^ (| float None) [connect-timeout-seconds None] #^ bool [trace-phases False]]
    (.__init__ (super))
    (setv normalized-method (.upper method))
    (when (not-in normalized-method _HTTP-METHODS)
      (raise (ValueError (+ "Unsupported HTTP method: " (repr method)))))
    (when (< max-retries 0)
      (raise (ValueError (+ "max_retries must be non-negative: "
                            (repr max-retries)))))
    (setv #^ str self.method normalized-method
          self.url url
          self.headers headers
          #^ (| (get dict #(str object)) None) self.params
          (if (isinstance params Mapping) (if (isinstance params dict) params (dict params)) params)
          #^ (| bytes str (get dict #(str object)) None) self.body
          (if (isinstance body Mapping) (if (isinstance body dict) body (dict body)) body)
          self.timeout-seconds timeout-seconds
          self.max-retries max-retries
          self.follow-redirects follow-redirects
          self.failures-as-values failures-as-values
          self.log-each-request log-each-request
          self.connect-timeout-seconds connect-timeout-seconds
          self.trace-phases trace-phases))

  (defn #^ str __repr__ [self]
    (+ "HttpRequest(" self.method " " (repr self.url) ")")))


;; Why a name lookup gave no address, as a closed set. The handler maps the lookup error's class — never its name or text — to
;; one of these: NOT-RESOLVED = the resolver answered that it could not resolve the name (no such name, or a failure it reported)
;; · TIMED-OUT = no answer came within the lookup's time limit.
(defenum ResolveFailureKind NOT-RESOLVED TIMED-OUT)
(setv ResolveFailureKind.__doc__ "Why a name lookup gave no address (HostNotResolved.kind): NOT-RESOLVED = the resolver answered
   that it could not resolve the name · TIMED-OUT = no answer within the time limit.")


(defrecord HostResolved
  "The addresses a name lookup answered (ResolveHost), in the resolver's order without repeats. Plain data -- not an effect."
  {:check [addresses]}
  (#^ (get tuple #(str ...)) addresses))


(defrecord HostNotResolved
  "No address came for a name lookup (ResolveHost). Plain data -- not an effect. kind = why, as ResolveFailureKind (branch on
   this); detail = the lookup error's class and text, for people and logs (do not branch on it)."
  (#^ ResolveFailureKind kind)
  (#^ str detail))


;; The answer type (ADR-DOE-API-001 R2) is the sum HostResolved | HostNotResolved -- a failed lookup is answered as a value, not an exception.
(defclass [(dataclass :frozen True)] ResolveHost [(get EffectBase (| HostResolved HostNotResolved))]
  "Name lookup effect: resolve host to its addresses without making a connection.

   yield ResolveHost(host=\"service.example\", timeout_seconds=5.0) -> HostResolved | HostNotResolved

   An HTTP request looks its host up inside making its connection, so a failed request cannot tell a failed lookup from a
   failed connection (both are CONNECT-FAILED). A caller that must tell them apart — a watcher that judges whether its own
   name lookups work — asks for the lookup alone. timeout-seconds = the limit for the whole lookup (> 0); past it the answer is
   TIMED-OUT. Answered by http-production-handler, with the same resolver the HTTP client's connections use."
  (#^ str host)
  (#^ float timeout-seconds)

  (defn #^ None __post-init__ [self]
    "Refuse a lookup with no host or no time limit when it is made, not when the handler runs it."
    (when (not (.strip self.host))
      (raise (ValueError "ResolveHost needs a host")))
    (when (<= self.timeout-seconds 0.0)
      (raise (ValueError (+ "timeout_seconds must be positive: " (repr self.timeout-seconds)))))))
