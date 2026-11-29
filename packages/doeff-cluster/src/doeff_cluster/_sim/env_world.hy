;;; 実行環境の準備の速い模擬の世界(2026-09-27)— 翻訳 env-translation(本番と同じ 1 つ)の下で、土台の偽物だけが答える:
;;;   子 process    doeff の scripted-process-handler に渡す台本 git(clone・cat-file・config・fetch・archive・diff・ls-tree)・tar・uv(この module の ScriptedCommand)
;;;   file system  doeff の memory-file-handler(置き場の中身と空き)
;;;   時計          呼び手が外側に置く仮想の時計(uv の sync と native の build は台本の中で眠る)
;;; 準備の判断(env_prepare の prepare-env)も翻訳も本物のまま走る。業務の要求に直に答える偽物は持たない。
;;;
;;; 世界の宣言 EnvWorld:
;;;   remotes     = url → commit → ツリーの中身(file の path と文字)。uv.lock の中身もツリーに入れる。
;;;   unlisted    = worker の鍵の表に載せない url(設定 runtime-env.repo-keys に載せない — 翻訳は宣言の綴りのまま鍵なしで clone する)。
;;;   unreachable = 初めから届かない url(git の clone と fetch が「Could not read from remote repository」で終わる — 走行の途中で
;;;                 変えるには set-unreachable)。
;;;   uv-failure  = uv の失敗を 1 つ起こす(UvFailure — uv の側の語で宣言する。sync の失敗は sync で・build の失敗は build で返る。
;;;                 業務の kind と一時かは翻訳 env-translation が出力と終わりから読み分ける — 世界は業務の語を持たない)。
;;;   disk-free   = 空き(byte)。child-protocol = root の中の子の入口の約束の版。
;;;   mounts      = この process の mount の表(/proc/self/mountinfo の中身 — 置き場の disk の種類を読む・#3676)。
;;;   tree-mount / tree-unmount = 翻訳の設定 runtime-env.tree-mount・tree-unmount(空 = 木を mount で置かない)。世界は台本の命令
;;;                 TREE-MOUNT-COMMAND・TREE-UNMOUNT-COMMAND(木を読み専用で見せる外の daemon の代役)を持つ: 置く命令は commit の木を dir の下へ
;;;                 書き(翻訳の file の効果の外 — 世界が書く)、mount の表に行を足す。外す命令は行を消し、dir を中身ごと消す。
;;;   mount-refused = 置く命令が断る commit(外の daemon の保存先にまだ無い commit の代役)。
;;; 模擬の uv.lock の書き方: 1 行 1 package で `名==版`、第三者の package の最上位の import の名は ` top=a,b` で添える
;;; (処理ステージ 10 の名前の影を起こすため)。editable で入る package は ` editable=<project の dir からの相対 path>` を添える
;;; (sync が venv の site-packages に本物の uv と同じ形の .pth — 中身は dir の絶対 path 1 行 — を置く)。`#` で始まる行は読まない。
;;; 依存の組の行は ` group=<組の名>`(無ければ本体の依存)、git から取る行は ` git=<url>` を添える。sync は --group で選んだ組と
;;; 本体の行だけを入れる。本物の uv と同じく、--locked は入れない組の行の git の先にも届こうとし(lock を解き直すため)、
;;; --frozen は入れる行の先にだけ届こうとする — 届かない先(unreachable)なら sync が終わる。
;;;
;;; 世界の移ろう物は全部 memory の置き場の /world の下の file に置く(台本は状態を持たない):
;;;   log.json        clone・fetch・展開・差(diff)・sync・download・build・bytecode の焼きの呼びの回数(read-world-log で読む)
;;;   notes.log       準備の記録の行(設定 runtime-env.notes)
;;;   uv-cache.json   取りに行った package の名(同じ lock の 2 回目は download 0)
;;;   uv-failure.json 今の uv の失敗(set-uv-failure で差し替える)
;;;   unreachable.json 今届かない url の列(set-unreachable で差し替える)
;;; mirror の中身は mirror の dir の remote-url(URL)と fetched(取った commit の行)。
;;;
;;;   (<- handlers (env-world world)) (with-handlers handlers program) — env-world は handler の列を返す Program(外側が先): memory の置き場・台本の子 process・翻訳の設定・翻訳。
;;;   外側に状態の置き場(doeff_core_effects の state)と時計が要る。
(require doeff-hy.macros [defk deff defhandler <- val var])
(val MODULE-TAGS {:context "runtime-env" :role "foundation"})
(require doeff-hy.record [defrecord defenum])
(import dataclasses [dataclass asdict])
(import enum [StrEnum])
(import functools [partial])
(import hashlib)
(import tomllib)
(import json)
(import re)
(import posixpath)
(import doeff_core_effects [Ask])
(import doeff_core_effects [ProcessOutcome RunProcess])
(import doeff_core_effects [PathKind FileFailed PathStat MemoryFile MemoryFiles ReadMemoryFiles StatPath ReadText WriteText AppendText MakeDirectory WalkTree
                           ListDirectory RemoveTree])
(import doeff_core_effects [memory-file-handler])
(import doeff_core_effects [ScriptedCommand ProcessScript scripted-process-handler])
(import doeff_time [Delay])
(import doeff_cluster._shared.intent.runtime_env_model [CHILD-PROTOCOL])
(import doeff_cluster._shared.intent.job_model [CHILD-ENTRY-PLACES])
(import doeff_cluster._worker.protocol.env_translation [env-translation])

(val SOURCE-SUFFIXES #(".py" ".hy"))
;; 展開の複製で持ち越さない dir(venv は元の root の絶対 path を持ち、.pyc は元の root の Hy で作った物)。
(val NOT-COPIED #("/.venv/" "/__pycache__/"))
;; 世界の置き場。
(val STATE-DIR "/state")
(val WORLD-DIR "/world")
(val LOG-PATH "/world/log.json")
(val NOTES-PATH "/world/notes.log")
(val CACHE-PATH "/world/uv-cache.json")
(val FAILURE-PATH "/world/uv-failure.json")
(val UNREACHABLE-PATH "/world/unreachable.json")
(val CODE-PREPARE "/tools/code_prepare.hy")
(val MOUNT-TABLE "/proc/self/mountinfo")
;; 模擬の mount の表: 根は overlay・state の置き場は block device の ext4(本番の worker の /work と同じ形)。
(val SIM-MOUNTS (+ "1 0 0:30 / / rw - overlay overlay rw\n"
                   "2 1 259:2 /kento/work /state rw,relatime - ext4 /dev/nvme0n1p2 rw\n"))
;; 本物の git・uv と同じ終わり(届かない・無い物 = 128・使い方の誤り = 129)と、失敗の出力の語(翻訳が本物と同じく読み分ける)。
(val GIT-FATAL 128)
(val BAD-USAGE 129)
(val UNREACHABLE-TEXT "fatal: Could not read from remote repository.\n")
(val LOG-FIELDS #("clones" "fetches" "head-fetches" "archives" "diffs" "expanded" "syncs" "downloads" "builds" "compiles" "stored"
                  "mounts" "unmounts" "marks"))
;; 木を読み専用で見せる外の daemon の代役の命令の名と、その命令を使う翻訳の設定の雛形(筋書きが EnvWorld の tree-mount・tree-unmount に置く)。
(val TREE-MOUNT-COMMAND "tree-mount")
(val TREE-UNMOUNT-COMMAND "tree-unmount")
(val TREE-MOUNT-TEMPLATE "tree-mount --read-only --commit {commit} {dir}")
(val TREE-UNMOUNT-TEMPLATE "tree-unmount {dir}")
;; 代役の命令が断った時の終わり。
(val REFUSED-CODE 1)
;; 模擬の焼く道具の保存先(source の中身で引く — 本物の code_store の代役・木の相対 path と中身の組を印の file の名にする)。
(val CODE-STORE-PATH "/world/code-store")


;; --- 世界の宣言 -----------------------------------------------------------------------------

;; uv の失敗の種類(uv の側の語):
;;   LOCK-OUTDATED       sync が「lock を直す必要があるが --locked」で終わる
;;   NO-INTERPRETER      sync が「Python の interpreter が無い」で終わる
;;   INDEX-UNREACHABLE   sync が package の index に届かない
;;   SDIST-BUILD-ERROR   sync が source の配布物の build に失敗する
;;   BUILD-KILLED        build が signal で殺される(負の終わり — cgroup の oom_kill は増えない)
;;   BUILD-MEMORY-KILLED build が cgroup の memory の上限で殺される(signal 9 の終わり・cgroup の memory.events の oom_kill が 1 増える — #3668)
;;   BUILD-ERROR         build が compiler の誤りで終わる(終わり 1)
(defenum UvFault LOCK-OUTDATED NO-INTERPRETER INDEX-UNREACHABLE SDIST-BUILD-ERROR BUILD-KILLED BUILD-MEMORY-KILLED BUILD-ERROR)
(val SYNC-FAULTS #(UvFault.LOCK-OUTDATED UvFault.NO-INTERPRETER UvFault.INDEX-UNREACHABLE UvFault.SDIST-BUILD-ERROR))
(val BUILD-FAULTS #(UvFault.BUILD-KILLED UvFault.BUILD-MEMORY-KILLED UvFault.BUILD-ERROR))
;; 模擬の worker の container の cgroup の memory の出来事の数え(本物と同じ path・同じ形 — 翻訳が子の前後で oom_kill を読む)。
(val CGROUP-DIR "/sys/fs/cgroup")
(val CGROUP-EVENTS-PATH "/sys/fs/cgroup/memory.events")
;; 模擬の container の memory の今と山(#3748 — 準備の Program が前後で読んで組みの山を印へ書く)。世界の build-memory が在る時だけ置き、
;; uv sync が山を「今 + build-memory」へ上げる(本物の kernel の memory.peak と同じく下がらない)。
(val CGROUP-CURRENT-PATH "/sys/fs/cgroup/memory.current")
(val CGROUP-PEAK-PATH "/sys/fs/cgroup/memory.peak")
(val SIM-MEMORY-CURRENT (* 256 1024 1024))


(defrecord UvFailure
  "世界が起こす uv の失敗 1 つ(fault = 種類・detail = 出力に添える文)。"
  (#^ UvFault fault)
  (#^ str detail))


(defrecord WorldFile
  "ツリーの中の file 1 つ(repo の中の相対 path と中身)。"
  (#^ str path)
  (#^ str text))


(defrecord WorldCommit
  "commit 1 つのツリー。"
  (#^ str sha)
  (#^ tuple files))


(defrecord WorldRemote
  "remote の repo 1 つ(push 済みの commit の列)。"
  (#^ str url)
  (#^ tuple commits))


(defrecord EnvWorld
  "速い模擬の外の世界の宣言(頭の註)。"
  (#^ tuple remotes)
  (setv #^ frozenset unlisted (frozenset))
  (setv #^ frozenset unreachable (frozenset))
  (setv #^ (| UvFailure None) uv-failure None)
  (setv #^ int disk-free (** 2 40))
  (setv #^ int child-protocol CHILD-PROTOCOL)
  ;; root の中で子の入口の解ける置き場(準備の確かめの答え entryPlace — None = どの置き場にも入口の無い root)。
  (setv #^ (| str None) entry-place (get CHILD-ENTRY-PLACES 0))
  (setv #^ str mounts SIM-MOUNTS)
  (setv #^ str tree-mount "")
  (setv #^ str tree-unmount "")
  (setv #^ frozenset mount-refused (frozenset))
  (setv #^ float cold-seconds 60.0)
  (setv #^ float warm-seconds 5.0)
  ;; commit 1 つの fetch にかかる仮想の秒(0 = 即座 — 同じ mirror への準備を並べる検が、先の fetch の途中に後の準備を入れる)。
  (setv #^ float fetch-seconds 0.0)
  ;; git update-ref を断る(ref の書きの失敗 — 錠の残り・disk が満ちた等の代役)。
  (setv #^ bool mark-refused False)
  ;; 組みの山の memory(byte — None = cgroup の memory.current と memory.peak を置かない台・#3748)。
  (setv #^ (| int None) build-memory None))


(defrecord EnvWorldLog
  "世界に起きた事の回数(筋書きの確かめに使う)。archives = git archive の呼び・diffs = git diff の呼び・expanded = tar が root の下へ書いた
   file の数(木を mirror から置いた file の数 — 写した file は含まない)・compiles = bytecode の焼きの子 process を起こした回数(全部の木を 1 回で焼く — 木の数
   ではない)・compiled-trees = bytecode を焼いた木と、その木の中の import の根(#(木 根の tuple) の列・焼いた順)・stored = 保存先の
   code から書いた .pyc の数(木ごとに足す・#3858)・entries = 最後の bytecode の焼く範囲の入口・rebuilt = 木ごとに焼いた source の
   相対 path(#(木 path の tuple) の列・焼いた順)・diffed = git diff で読んだ 2 つの commit(#(旧 新) の列・読んだ順 — どの root を写し元に
   選んだかを commit で確かめる)・head-fetches = 全部の head を取り直す git fetch の呼び・mounts・unmounts = 木を置く・外す代役の命令が
   通った回数・marks = mirror の ref を取った commit へ動かした git update-ref の呼び・notes = 準備の記録の行。"
  (setv #^ int clones 0)
  (setv #^ int fetches 0)
  (setv #^ int head-fetches 0)
  (setv #^ int archives 0)
  (setv #^ int diffs 0)
  (setv #^ int expanded 0)
  (setv #^ int syncs 0)
  (setv #^ int downloads 0)
  (setv #^ int builds 0)
  (setv #^ int compiles 0)
  (setv #^ int stored 0)
  (setv #^ int mounts 0)
  (setv #^ int unmounts 0)
  (setv #^ int marks 0)
  (setv #^ tuple entries #())
  (setv #^ tuple compiled-trees #())
  (setv #^ tuple rebuilt #())
  (setv #^ tuple diffed #())
  (setv #^ tuple notes #()))


;; --- 純粋な換算 ---------------------------------------------------------------------------

(defk lock-lines [text]
  {:pre [(: text str)] :post [(: % tuple)]}
  "模擬の uv.lock の行 → #(\"名==版\" 最上位の名の tuple) の列(download の数と名前の影を数えるため)。"
  (var out [])
  (for [line (.splitlines text)]
    (val body (.strip line))
    (when (and body (not (.startswith body "#")))
      (val parts (.split body))
      (val tops (lfor p (cut parts 1 None) :if (.startswith p "top=") t (.split (cut p 4 None) ",") :if t t))
      (.append out #((get parts 0) (tuple tops)))))
  (tuple out))


(defk lock-editables [text]
  {:pre [(: text str)] :post [(: % tuple)]}
  "模擬の uv.lock の行のうち editable で入る物 → #(package の名 project の dir からの相対 path) の列。"
  (var out [])
  (for [line (.splitlines text)]
    (val body (.strip line))
    (when (and body (not (.startswith body "#")))
      (val parts (.split body))
      (for [p (cut parts 1 None)]
        (when (.startswith p "editable=")
          (.append out #((get (.split (get parts 0) "==") 0) (cut p (len "editable=") None)))))))
  (tuple out))


(defrecord LockEntry
  "模擬の uv.lock の行 1 つの、入れる組と取りに行く先(name = `名==版`・group = 依存の組の名 — None は本体の依存・
   git = git の取りに行く先の url — None は index から取る)。"
  (#^ str name)
  (#^ (| str None) group)
  (#^ (| str None) git))


(defk lock-attributes [text]
  {:pre [(: text str)] :post [(: % (get tuple #(LockEntry ...)))]}
  "模擬の uv.lock の行 → LockEntry の列(入れる組と、git の取りに行く先に届くかを数えるため)。"
  (tuple (gfor line (.splitlines text)
               :setv body (.strip line)
               :if (and body (not (.startswith body "#")))
               :setv parts (.split body)
               (LockEntry :name (get parts 0)
                          :group (next (gfor p (cut parts 1 None) :if (.startswith p "group=") (cut p (len "group=") None)) None)
                          :git (next (gfor p (cut parts 1 None) :if (.startswith p "git=") (cut p (len "git=") None)) None)))))


(defk commit-of [world sha]
  {:pre [(: world EnvWorld) (: sha str)] :post [(: % (| WorldCommit None))]}
  "sha の commit(どの remote にも無ければ None)。"
  (next (gfor r world.remotes c r.commits :if (= c.sha sha) c) None))


(defk option-of [args flag]
  {:pre [(: args tuple) (: flag str)] :post [(: % (| str None))]}
  "命令の引数から flag の次の値を読むため(無ければ None)。"
  (if (in flag args) (get args (+ (.index args flag) 1)) None))


(defk required-option-of [args flag]
  {:pre [(: args tuple) (: flag str)] :post [(: % str)]}
  "命令の引数から flag の次の値を読むため(翻訳が必ず添える flag — 無ければ台本が知らない形なので名指しで落とす)。"
  (<- found (| str None) (option-of args flag))
  (match found
    None (raise (ValueError (.format "台本が知らない形: {} の値が無い: {}" flag args)))
    value value))


(defk options-of [args flag]
  {:pre [(: args tuple) (: flag str)] :post [(: % tuple)]}
  "命令の引数から繰り返す flag の値を全部読むため。"
  (tuple (gfor #(i a) (enumerate args) :if (and (= a flag) (< (+ i 1) (len args))) (get args (+ i 1)))))


;; --- 世界の file の読み書き(file system の effect だけ) --------------------------------------------------

(defk read-json [path default]
  {:pre [(: path str) (: default (| dict list None))] :post [(: % (| dict list None))]}
  "世界の JSON の file を読むため(無ければ default)。"
  (<- seen (| str FileFailed) (ReadText path))
  (if (isinstance seen FileFailed) default (json.loads seen)))


(defk write-json [path value]
  {:pre [(: path str) (: value (| dict list None))] :post [(: % None)]}
  "世界の JSON の file を書くため。"
  (<- (WriteText path (json.dumps value :ensure-ascii False :sort-keys True)))
  None)


(defk bump [changes]
  {:pre [(: changes dict)] :post [(: % None)]}
  "世界の log の回数を足し、列の欄(entries は置き換え・compiled-trees と rebuilt は後ろへ足す)を書くため。"
  (<- log dict (read-json LOG-PATH {}))
  (for [#(k v) (.items changes)]
    (cond
      (in k LOG-FIELDS) (setv (get log k) (+ (.get log k 0) v))
      (in k #("compiled-trees" "rebuilt" "diffed")) (setv (get log k) (+ (.get log k []) [v]))
      True (setv (get log k) v)))
  (<- (write-json LOG-PATH log))
  None)


(defk write-file [path text]
  {:pre [(: path str) (: text str)] :post [(: % None)]}
  "親の dir を作ってから file を書くため。"
  (<- (MakeDirectory (posixpath.dirname path)))
  (<- (WriteText path text))
  None)


(defk read-or-empty [path]
  {:pre [(: path str)] :post [(: % str)]}
  "file の中身(無ければ空)。"
  (<- seen (| str FileFailed) (ReadText path))
  (if (isinstance seen FileFailed) "" seen))


(defk sources-under [root]
  {:pre [(: root str)] :post [(: % tuple)]}
  "root の下の source(.py・.hy — venv と __pycache__ の下を除く)の絶対 path の列。"
  (<- listed (| tuple FileFailed) (WalkTree root))
  (if (isinstance listed FileFailed)
      #()
      (tuple (gfor e listed
                   :setv path (posixpath.join root e.name)
                   :if (and (= e.kind PathKind.FILE) (.endswith path SOURCE-SUFFIXES)
                            (not (any (gfor n NOT-COPIED (in n (+ "/" e.name))))))
                   path))))


(defk top-names [root]
  {:pre [(: root str)] :post [(: % frozenset)]}
  "root の dir の下の import の対象になる最上位の名(source を持つ dir と module)。"
  (<- sources tuple (sources-under root))
  (frozenset (gfor path sources
                   :setv rest (cut path (+ (len root) 1) None)
                   :setv head (get (.split rest "/") 0)
                   (if (in "/" rest) head (get (.rsplit head "." 1) 0)))))


;; --- git ----------------------------------------------------------------------------------

(defk unreachable-now []
  {:pre [] :post [(: % tuple)] :tags {:context "runtime-env" :role "foundation"}}
  "今届かない url の列(世界の file から — set-unreachable で走行の途中に変わる)。"
  (<- seen list (read-json UNREACHABLE-PATH []))
  (tuple seen))


(defk git-clone [world args]
  {:pre [(: world EnvWorld) (: args tuple)] :post [(: % ProcessOutcome)]}
  "git clone --bare <url> <tmp> に答えるため(届かない url は本物と同じ語で終わる・mirror の dir に URL と取った commit の file を置く)。"
  (val url (get args -2))
  (val tmp (get args -1))
  (<- unreachable tuple (unreachable-now))
  (if (in url unreachable)
      (ProcessOutcome :stdout "" :stderr UNREACHABLE-TEXT :exit-code GIT-FATAL)
      (do (<- (write-file (posixpath.join tmp "remote-url") url))
          (<- (write-file (posixpath.join tmp "fetched") ""))
          (<- (bump {"clones" 1}))
          (ProcessOutcome :stdout "" :stderr "" :exit-code 0))))


(defk git-cat-file [argv args]
  {:pre [(: argv tuple) (: args tuple)] :post [(: % ProcessOutcome)]}
  "git cat-file -e <sha>^{commit} に答えるため(mirror に取った commit なら 0)。"
  (<- mirror str (required-option-of argv "-C"))
  (<- fetched str (read-or-empty (posixpath.join mirror "fetched")))
  (val sha (.removesuffix (get args -1) "^{commit}"))
  (if (in sha (.splitlines fetched)) (ProcessOutcome :stdout "" :stderr "" :exit-code 0) (ProcessOutcome :stdout "" :stderr "fatal: Not a valid object name\n" :exit-code 1)))


(defk git-config [argv]
  {:pre [(: argv tuple)] :post [(: % ProcessOutcome)]}
  "git config --get remote.origin.url に答えるため。"
  (<- mirror str (required-option-of argv "-C"))
  (<- url str (read-or-empty (posixpath.join mirror "remote-url")))
  (ProcessOutcome :stdout (+ url "\n") :stderr "" :exit-code 0))


(defk git-fetch [world argv args]
  {:pre [(: world EnvWorld) (: argv tuple) (: args tuple)] :post [(: % ProcessOutcome)]}
  "git fetch origin <sha|+refs/heads/*…> に答えるため(remote に在る commit を mirror に取る・届かない url は本物と同じ語で終わる)。"
  (<- mirror str (required-option-of argv "-C"))
  (<- url str (read-or-empty (posixpath.join mirror "remote-url")))
  (val ref (get args -1))
  (<- commit (| WorldCommit None) (commit-of world ref))
  (<- fetched str (read-or-empty (posixpath.join mirror "fetched")))
  (<- unreachable tuple (unreachable-now))
  (cond
    (in url unreachable) (ProcessOutcome :stdout "" :stderr UNREACHABLE-TEXT :exit-code GIT-FATAL)
    (.startswith ref "+refs/") (do (<- (bump {"head-fetches" 1}))
                                   (ProcessOutcome :stdout "" :stderr "" :exit-code 0))
    (is commit None) (ProcessOutcome :stdout "" :stderr (.format "fatal: couldn't find remote ref {}\n" ref) :exit-code GIT-FATAL)
    (in ref (.splitlines fetched)) (do (<- (bump {"fetches" 1}))
                                       (ProcessOutcome :stdout "" :stderr "" :exit-code 0))
    True (do (<- (bump {"fetches" 1}))
             (when (> world.fetch-seconds 0)
               (<- (Delay world.fetch-seconds)))
             ;; 待った後に読み直す(並んだ別の fetch が同じ mirror に書いた行を消さない)。
             (<- now str (read-or-empty (posixpath.join mirror "fetched")))
             (<- (WriteText (posixpath.join mirror "fetched") (if (in ref (.splitlines now)) now (+ now ref "\n"))))
             (ProcessOutcome :stdout "" :stderr "" :exit-code 0))))


(defk git-count-objects [argv]
  {:pre [(: argv tuple)] :post [(: % ProcessOutcome)]}
  "git -C <mirror> count-objects -v に答えるため(取った commit 1 つを pack の object 1 つ・1 KiB と数える — fetch の取った量の記録の元)。"
  (<- mirror str (required-option-of argv "-C"))
  (<- fetched str (read-or-empty (posixpath.join mirror "fetched")))
  (val n (len (.splitlines fetched)))
  (ProcessOutcome :stdout (.format "count: 0\nsize: 0\nin-pack: {0}\npacks: 1\nsize-pack: {0}\n" n) :stderr "" :exit-code 0))


(defk git-update-ref [world argv args]
  {:pre [(: world EnvWorld) (: argv tuple) (: args tuple)] :post [(: % ProcessOutcome)]}
  "git -C <mirror> update-ref <ref> <sha> に答えるため(mirror に取った commit なら ref の先を mirror の file marked に書く・取っていない
   commit は本物と同じく失敗で終わる)。"
  (<- mirror str (required-option-of argv "-C"))
  (<- fetched str (read-or-empty (posixpath.join mirror "fetched")))
  (val sha (get args -1))
  (if (and (in sha (.splitlines fetched)) (not world.mark-refused))
      (do (<- (WriteText (posixpath.join mirror "marked") (+ (get args 1) " " sha "\n")))
          (<- (bump {"marks" 1}))
          (ProcessOutcome :stdout "" :stderr "" :exit-code 0))
      (ProcessOutcome :stdout "" :stderr (.format "fatal: {}: not a valid SHA1\n" sha) :exit-code GIT-FATAL)))


(defk git-archive [world args]
  {:pre [(: world EnvWorld) (: args tuple)] :post [(: % ProcessOutcome)]}
  "git archive --format=tar -o <archive> <sha> [-- <path>…] に答えるため(tar の台本が読む形 — path → 中身の JSON — で commit の木を書く。
   path が在れば、その path の file だけ)。"
  (<- archive str (required-option-of args "-o"))
  (val sha (get args (+ (.index args "-o") 2)))
  (val wanted (if (in "--" args) (frozenset (cut args (+ (.index args "--") 1) None)) None))
  (<- commit (| WorldCommit None) (commit-of world sha))
  (if (is commit None)
      (ProcessOutcome :stdout "" :stderr "fatal: not a valid object name\n" :exit-code GIT-FATAL)
      (do (<- (write-json archive (dfor f commit.files :if (or (is wanted None) (in f.path wanted)) f.path f.text)))
          (<- (bump {"archives" 1}))
          (ProcessOutcome :stdout "" :stderr "" :exit-code 0))))


(defk mirror-commit [world argv sha]
  {:pre [(: world EnvWorld) (: argv tuple) (: sha str)] :post [(: % (| WorldCommit None))]}
  "mirror(git -C の dir)が取っている commit sha の木(mirror に取っていない commit は None — 本物の git は bad object で終わる)。"
  (<- mirror str (required-option-of argv "-C"))
  (<- fetched str (read-or-empty (posixpath.join mirror "fetched")))
  (if (in sha (.splitlines fetched))
      (do (<- commit (| WorldCommit None) (commit-of world sha))
          commit)
      None))


(defk nul-joined [words]
  {:pre [(: words tuple)] :post [(: % str)]}
  "git の -z の出力の形(語ごとに NUL を添える)にするため。"
  (.join "" (gfor w words (+ w "\0"))))


(defk git-diff [world argv args]
  {:pre [(: world EnvWorld) (: argv tuple) (: args tuple)] :post [(: % ProcessOutcome)]}
  "git -C <mirror> diff --name-status --no-renames -z <old> <new> に答えるため(2 つの commit の木の差 — 増えた A・変わった M・消えた D を
   path の順に・どちらかの commit が mirror に無ければ bad object で終わる)。"
  (<- old (| WorldCommit None) (mirror-commit world argv (get args -2)))
  (<- new (| WorldCommit None) (mirror-commit world argv (get args -1)))
  (if (or (is old None) (is new None))
      (ProcessOutcome :stdout "" :stderr "fatal: bad object\n" :exit-code GIT-FATAL)
      (do (val before (dfor f old.files f.path f.text))
          (val after (dfor f new.files f.path f.text))
          (val lines (tuple (gfor p (sorted (| (set before) (set after)))
                                  :setv status (cond (not-in p before) "A" (not-in p after) "D" (!= (get before p) (get after p)) "M" True None)
                                  :if (is-not status None)
                                  w #(status p)
                                  w)))
          (<- (bump {"diffs" 1 "diffed" [old.sha new.sha]}))
          (<- text str (nul-joined lines))
          (ProcessOutcome :stdout text :stderr "" :exit-code 0))))


(defk git-ls-tree [world argv args]
  {:pre [(: world EnvWorld) (: argv tuple) (: args tuple)] :post [(: % ProcessOutcome)]}
  "git -C <mirror> ls-tree -r -z <sha> に答えるため(commit の追跡 path の全部 — path の順・1 つ = `<mode> blob <object>\\t<path>`。世界の
   file は普通の file だけなので mode は 100644・object は 0 の並び)。"
  (<- commit (| WorldCommit None) (mirror-commit world argv (get args -1)))
  (if (is commit None)
      (ProcessOutcome :stdout "" :stderr "fatal: Not a valid object name\n" :exit-code GIT-FATAL)
      (do (<- text str (nul-joined (tuple (gfor path (sorted (gfor f commit.files f.path)) (.format "100644 blob {}\t{}" (* "0" 40) path)))))
          (ProcessOutcome :stdout text :stderr "" :exit-code 0))))


(defk git-script [world commands request]
  {:pre [(: world EnvWorld) (: commands tuple) (: request RunProcess)] :post [(: % ProcessOutcome)]}
  "翻訳が出す git の問い(clone・cat-file・config・fetch・update-ref・count-objects・archive・diff・ls-tree)に世界から答える台本。"
  (val argv (tuple request.argv))
  (val args (if (in "-C" argv) (cut argv 3 None) (cut argv 1 None)))
  (<- answer ProcessOutcome
      (match (if args (get args 0) "")
        "clone" (git-clone world args)
        "cat-file" (git-cat-file argv args)
        "config" (git-config argv)
        "fetch" (git-fetch world argv args)
        "update-ref" (git-update-ref world argv args)
        "count-objects" (git-count-objects argv)
        "archive" (git-archive world args)
        "diff" (git-diff world argv args)
        "ls-tree" (git-ls-tree world argv args)
        _ (ProcessOutcome :stdout "" :stderr (.format "usage: git の台本が知らない形: {}\n" argv) :exit-code BAD-USAGE)))
  answer)


;; --- tar -------------------------------------------------------------------------------------

(defk tar-script [commands request]
  {:pre [(: commands tuple) (: request RunProcess)] :post [(: % ProcessOutcome)]}
  "tar -xvf <archive> -C <dest> に答える台本(git の台本が書いた archive の中身を dest の下へ置く — 書いた file の数は
   log の expanded: 翻訳が展開した file の数の、台本側の数え。-v の一覧は GNU tar と同じく標準出力に 1 file 1 行)。"
  (val argv (tuple request.argv))
  (<- archive str (required-option-of argv "-xvf"))
  (<- dest str (required-option-of argv "-C"))
  (<- tree dict (read-json archive {}))
  (for [#(path text) (.items tree)]
    (<- (write-file (posixpath.join dest path) text)))
  (<- (bump {"expanded" (len tree)}))
  (ProcessOutcome :stdout (.join "" (gfor path tree (+ path "\n"))) :stderr "" :exit-code 0))


;; --- 木を読み専用で見せる外の daemon の代役 --------------------------------------------------------

(defk tree-mount-script [world commands request]
  {:pre [(: world EnvWorld) (: commands tuple) (: request RunProcess)] :post [(: % ProcessOutcome)]}
  "tree-mount --read-only --commit <sha> <dir> に答える台本: 断る commit(mount-refused)・世界に無い commit・中身の在る dir は断り、
   それ以外は commit の木を dir の下へ書いて mount の表に dir の行を足す(本物の daemon と同じく、置いた木の file は翻訳が書かない)。"
  (val argv (tuple request.argv))
  (<- sha str (required-option-of argv "--commit"))
  (val dir (get argv -1))
  (<- commit (| WorldCommit None) (commit-of world sha))
  (<- listed (| tuple FileFailed) (ListDirectory dir))
  (cond
    (in sha world.mount-refused)
    (ProcessOutcome :stdout "" :stderr (.format "commit {} is not in the store\n" sha) :exit-code REFUSED-CODE)
    (is commit None)
    (ProcessOutcome :stdout "" :stderr (.format "no commit {}\n" sha) :exit-code REFUSED-CODE)
    (and (isinstance listed tuple) listed)
    (ProcessOutcome :stdout "" :stderr (.format "{} is not empty\n" dir) :exit-code REFUSED-CODE)
    True
    (do (for [f commit.files]
          (<- (write-file (posixpath.join dir f.path) f.text)))
        (<- table str (read-or-empty MOUNT-TABLE))
        (<- (WriteText MOUNT-TABLE (+ table (.format "90 1 0:90 / {} ro,nosuid,nodev - fuse.tree tree ro\n" dir)) :replace True))
        (<- (bump {"mounts" 1}))
        (ProcessOutcome :stdout (.format "mounted {}\n" dir) :stderr "" :exit-code 0))))


(defk tree-unmount-script [commands request]
  {:pre [(: commands tuple) (: request RunProcess)] :post [(: % ProcessOutcome)]}
  "tree-unmount <dir> に答える台本: mount の表に dir の行が無ければ断り、在れば行を消して dir を中身ごと消す(本物の daemon が mount を
   外して空の mount 点を消すのと同じ — 木の file は翻訳の消しを通らない)。"
  (val dir (get (tuple request.argv) -1))
  (<- table str (read-or-empty MOUNT-TABLE))
  (val lines (.splitlines table :keepends True))
  (val kept (lfor line lines :if (!= (get (+ (.split line " ") ["" "" "" "" ""]) 4) dir) line))
  (if (= (len kept) (len lines))
      (ProcessOutcome :stdout "" :stderr (.format "{} is not mounted\n" dir) :exit-code REFUSED-CODE)
      (do (<- (WriteText MOUNT-TABLE (.join "" kept) :replace True))
          (<- (RemoveTree dir))
          (<- (bump {"unmounts" 1}))
          (ProcessOutcome :stdout (.format "closed {}\n" dir) :stderr "" :exit-code 0))))


;; --- uv -----------------------------------------------------------------------------------

(defk uv-failure-now []
  {:pre [] :post [(: % (| UvFailure None))] :tags {:context "runtime-env" :role "foundation"}}
  "今の uv の失敗(世界の file から — set-uv-failure で走行の途中に変わる)。"
  ;; 失敗の file は {"fault" … "detail" …} の 1 つの object — list の JSON なら世界の file の形が壊れているので、型を書いた束縛で断る。
  (<- seen (| dict None) (read-json FAILURE-PATH None))
  (if (is seen None)
      None
      (UvFailure :fault (UvFault (get seen "fault")) :detail (get seen "detail"))))


(defk sync-failure-text [failure]
  {:pre [(: failure UvFailure)] :post [(: % str)] :tags {:context "runtime-env" :role "foundation"}}
  "uv sync の失敗を本物の uv と同じ語の出力にするため(業務の kind と一時かは翻訳が本物と同じくこの語から読み分ける)。"
  (match failure.fault
    UvFault.LOCK-OUTDATED "error: The lockfile at `uv.lock` needs to be updated, but `--locked` was provided.\n"
    UvFault.NO-INTERPRETER "error: No interpreter found for Python\n"
    UvFault.INDEX-UNREACHABLE "error: Failed to fetch: `https://pypi.org/simple`\n"
    _ "error: Failed to build the source distribution\n"))


(defk raise-memory-peak [world]
  {:pre [(: world EnvWorld)] :post [(: % None)]}
  "模擬の kernel の memory.peak を、組みの山(今 + world.build-memory)まで上げるため(下げない — 本物の memory.peak と同じ)。build-memory の
   無い台では何もしない(file が無い)。"
  (when (is-not world.build-memory None)
    (<- seen (| str FileFailed) (ReadText CGROUP-PEAK-PATH))
    (val before (if (isinstance seen str) (int (.strip seen)) 0))
    (<- (WriteText CGROUP-PEAK-PATH (.format "{}\n" (max before (+ SIM-MEMORY-CURRENT world.build-memory))))))
  None)


(defk uv-sync [world args environment]
  {:pre [(: world EnvWorld) (: args tuple) (: environment (| str None))] :post [(: % ProcessOutcome)]}
  "uv sync(--frozen か --locked)に答える: 入れる組の package のうち cache に無い物を取りに行き(冷たい秒)、venv と editable の .pth を置く。
   venv の置き場は本物の uv と同じく、環境変数 UV_PROJECT_ENVIRONMENT(environment)が在ればそこ・無ければ <project>/.venv。
   本物の uv と同じく、--locked は lock が pyproject と合うかを解き直すので、入れない組の行の git の取りに行く先にも届こうとする
   (届かなければ sync が終わる)。--frozen は入れる組の行の先にだけ届こうとする。"
  (<- pdir str (required-option-of args "--project"))
  (<- python str (required-option-of args "--python"))
  (<- no-install tuple (options-of args "--no-install-package"))
  (<- selected tuple (options-of args "--group"))
  (val locked (in "--locked" args))
  (<- failure (| UvFailure None) (uv-failure-now))
  (<- lock str (read-or-empty (posixpath.join pdir "uv.lock")))
  (<- entries tuple (lock-attributes lock))
  (<- unreachable tuple (unreachable-now))
  (val blocked (next (gfor e entries
                           :if (and e.git (or locked (is e.group None) (in e.group selected)) (in e.git unreachable))
                           e)
                     None))
  (cond
    (and failure (in failure.fault SYNC-FAULTS))
      (do (<- text str (sync-failure-text failure))
          (ProcessOutcome :stdout "" :stderr (+ text failure.detail "\n") :exit-code 1))
    blocked
      (ProcessOutcome :stdout ""
                      :stderr (.format "error: Failed to download and build `{} @ git+{}`\n  Caused by: Git operation failed\n{}"
                                       blocked.name blocked.git UNREACHABLE-TEXT)
                      :exit-code 1)
    True
      (do (<- lines tuple (lock-lines lock))
          (<- cached list (read-json CACHE-PATH []))
          ;; 入れない組(--group で選ばれていない組)の行は取りに行かない(--no-default-groups の下の本物の uv と同じ)。
          (val skipped (sfor e entries :if (and e.group (not-in e.group selected)) e.name))
          (val wanted (lfor #(name _) lines :if (and (not-in (get (.split name "==") 0) no-install) (not-in name skipped)) name))
          (val missing (lfor name wanted :if (not-in name cached) name))
          (<- (write-json CACHE-PATH (+ cached missing)))
          (<- (Delay (if missing world.cold-seconds world.warm-seconds)))
          ;; 組みの山(#3748): sync の間に container の memory.peak が上がる(build-memory の在る台だけ)。
          (<- (raise-memory-peak world))
          (val venv (if environment environment (posixpath.join pdir ".venv")))
          (val site (posixpath.join venv "lib" (+ "python" python) "site-packages"))
          (<- (write-file (posixpath.join venv "pyvenv.cfg") (.format "python = {}\n" python)))
          (<- (write-file (posixpath.join venv "bin" "python") ""))
          (<- (MakeDirectory site))
          ;; editable の package は、本物の uv と同じく site-packages に dir の絶対 path 1 行の .pth を置く。
          (<- editables tuple (lock-editables lock))
          (for [#(name rel) editables]
            (<- (WriteText (posixpath.join site (.format "_editable_impl_{}.pth" (.replace name "-" "_")))
                           (posixpath.normpath (posixpath.join pdir rel)))))
          ;; 入れた package ごとに、本物の uv と同じ名の dist-info の dir(`<正規化した名>-<版>.dist-info/METADATA`)を置く(翻訳は
          ;; venv の Hy の版をこの名から読む — #3706)。版の無い行(`==` の無い行)は置かない。
          (val installed (tuple (gfor line wanted :setv parts (.partition line "==") :if (get parts 2)
                                      #((.replace (.lower (get parts 0)) "-" "_") (get parts 2)))))
          (for [#(package version) installed]
            (<- (write-file (posixpath.join site (.format "{}-{}.dist-info" package version) "METADATA")
                            (.format "Name: {}\nVersion: {}\n" package version))))
          ;; 入れた package の最上位の名ごとに source(`<名>/__init__.py`)を置く。本物の uv と同じく、--compile-bytecode の時だけ
          ;; 入れる時に bytecode(`<名>/__pycache__/__init__.cpython-<版の数字>.pyc`)も焼く — 無ければ job が最初の import で焼く(#3695)。
          (val compiled (in "--compile-bytecode" args))
          (val tag (.format "cpython-{}" (.replace python "." "")))
          (val tops (lfor #(name names) lines :if (in name wanted) top names top))
          (for [top tops]
            (<- (write-file (posixpath.join site top "__init__.py") ""))
            (when compiled
              (<- (write-file (posixpath.join site top "__pycache__" (.format "__init__.{}.pyc" tag)) ""))))
          (<- (bump {"syncs" 1 "downloads" (len missing)}))
          (ProcessOutcome :stdout "" :stderr (.format "Prepared {} packages in 1ms\n" (len missing)) :exit-code 0))))


(defk cgroup-events-text [oom-kills]
  {:pre [(: oom-kills int)] :post [(: % str)]}
  "模擬の cgroup の memory.events の中身を本物と同じ行の形で作るため(oom_kill の数だけが動く)。"
  (.format "low 0\nhigh 0\nmax 0\noom {}\noom_kill {}\noom_group_kill 0\n" oom-kills oom-kills))


(defk count-oom-kill []
  {:pre [] :post [(: % None)]}
  "模擬の kernel が cgroup の memory の上限で子を殺した印を残すため: memory.events の oom_kill を 1 増やす(本物と同じ形の行)。"
  (<- seen (| str FileFailed) (ReadText CGROUP-EVENTS-PATH))
  (val text (if (isinstance seen str) seen ""))
  (val found (re.search r"(?m)^oom_kill (\d+)$" text))
  (val count (if found (int (.group found 1)) 0))
  (<- (WriteText CGROUP-EVENTS-PATH (! (cgroup-events-text (+ count 1)))))
  None)


(defk tree-digest [root]
  {:pre [(: root str)] :post [(: % str)]}
  "root の下の file の相対 path と中身の sha256(模擬の build の口の保存先の鍵 — 本物の口と同じく、中身が同じなら同じ値)。"
  (<- listed (| tuple FileFailed) (WalkTree root))
  (var parts #())
  (when (not (isinstance listed FileFailed))
    (for [e (sorted listed :key (fn [e] e.name))]
      (when (= e.kind PathKind.FILE)
        (<- text str (read-or-empty (posixpath.join root e.name)))
        (:= parts (+ parts #((+ e.name "\0" text)))))))
  (.hexdigest (hashlib.sha256 (.encode (.join "\n" parts) "utf-8"))))


(defk project-name [source]
  {:pre [(: source str)] :post [(: % str)]}
  "source の dir の pyproject.toml の [project] の name(本物の build の口が報告に書く名と同じ — 無ければ口と同じく unnamed)。"
  (<- text str (read-or-empty (posixpath.join source "pyproject.toml")))
  (match (.get (tomllib.loads text) "project")
    {"name" name} :if (isinstance name str) name
    _ "unnamed"))


(defk env-value [request name]
  {:pre [(: request RunProcess) (: name str)] :post [(: % (| str None))]}
  "子 process に足した環境変数 name の値(無ければ None)。"
  (next (gfor e request.env :if (= e.name name) e.value) None))


(defk uv-build [world request]
  {:pre [(: world EnvWorld) (: request RunProcess)] :post [(: % ProcessOutcome)]}
  "uv build --wheel --out-dir <dir> <source> に答える(本物の build の口と同じ形 — #3860): source の中身の鍵で保存先
   (env DOEFF_WHEEL_CACHE の <source の名>-<鍵>/)を引き、在れば組まず、無ければ native の build(冷たい秒)で組んで置く。どちらも
   out の dir に写しを置き、報告の file(env DOEFF_WHEEL_REPORT)へ保存先の中の wheel と組んだかの 1 行を足す。"
  (val args (tuple request.argv))
  (<- failure (| UvFailure None) (uv-failure-now))
  (if (and failure (in failure.fault BUILD-FAULTS))
      ;; signal での終了は負の終わり、compiler の誤りは 1 — 一時か恒久かは翻訳が本物と同じく終わりで読み分ける。memory の上限で殺された
      ;; 時は、本物の kernel と同じく cgroup の oom_kill を 1 増やしてから signal 9 で終わる。
      (do (when (= failure.fault UvFault.BUILD-MEMORY-KILLED)
            (<- (count-oom-kill)))
          (ProcessOutcome :stdout "" :stderr (+ failure.detail "\n")
                          :exit-code (if (in failure.fault #(UvFault.BUILD-KILLED UvFault.BUILD-MEMORY-KILLED)) -9 1)))
      (do (<- out str (required-option-of args "--out-dir"))
          (val source (get args -1))
          (<- package str (project-name source))
          (<- cache (| str None) (env-value request "DOEFF_WHEEL_CACHE"))
          (<- report (| str None) (env-value request "DOEFF_WHEEL_REPORT"))
          (<- key str (tree-digest source))
          (val stored (posixpath.join (or cache "/world/wheel-cache") (.format "{}-{}" package (cut key 0 32)) (+ package ".whl")))
          (<- seen str (read-or-empty stored))
          (val built (not seen))
          (when built
            (<- (Delay world.cold-seconds))
            (<- (write-file stored "wheel"))
            (<- (bump {"builds" 1})))
          (<- (write-file (posixpath.join out (+ package ".whl")) "wheel"))
          (when report
            (<- prior str (read-or-empty report))
            (<- (write-file report (+ prior (json.dumps {"project" package "wheel" stored "built" built}) "\n"))))
          (ProcessOutcome :stdout "" :stderr "" :exit-code 0))))


(defk uv-pip [args]
  {:pre [(: args tuple)] :post [(: % ProcessOutcome)]}
  "uv pip install --no-deps --python <venv の python> <wheel>… に答える: venv の wheels/ に入れた印を置く。"
  (<- python str (required-option-of args "--python"))
  (val venv (posixpath.dirname (posixpath.dirname python)))
  (val wheels (cut args (+ (.index args python) 1) None))
  (for [w wheels]
    (<- (write-file (posixpath.join venv "wheels" (posixpath.basename w)) (posixpath.basename w))))
  (ProcessOutcome :stdout "" :stderr "" :exit-code 0))


;; 模擬の焼く道具が全体の行で報告する処理ごとの秒(本物の道具と同じ形・小数 2 桁まで)。準備が印へそのまま写すかを検で見分けるため、どれも
;; 違う 0 でない値にする(0 で埋める写し間違いと区別できる)。
(val BAKE-COMPILE-SECONDS 1.5)
(val BAKE-CLOSURE-SECONDS 0.75)
(val BAKE-SCAN-SECONDS 0.5)
(val BAKE-CARRY-SECONDS 0.25)
;; 模擬の焼く道具が並列数の行(bake_plan の jobs-line の形)で名乗る並列数(1 でない値 — 既定の写し間違いと区別する)。
(val BAKE-JOBS 3)


(defk store-mark [rel text]
  {:pre [(: rel str) (: text str)] :post [(: % str)] :tags {:context "doeff-cluster" :role "judgment"}}
  "模擬の保存先の印の file の path(木の中の相対 path と中身の sha256 — 版と木の dir に依らない)。"
  (posixpath.join CODE-STORE-PATH (.hexdigest (hashlib.sha256 (.encode (+ rel "\0" text) "utf-8")))))


(defk uv-compile [args]
  {:pre [(: args tuple)] :post [(: % ProcessOutcome)]}
  "uv run … hy <code_prepare> --revision … [--entries …] --tree <木> --roots <根,…> … に答える: 本物の道具と同じく全部の木を 1 回の呼びで
   用意した形の報告(木ごとの行と全体の行)を返し、根の下に焼く source が 1 つも無い木は その木の問題の行で返す(どれかの木に問題が在れば
   終わり 1)。.pyc は source の中身で引く保存先(模擬は世界の印の file)から書き(stored)、印の無い source を焼いて印を置く(rebuilt)—
   版や木の dir が違っても中身の同じ source は焼かない(#3858)。模擬は .pyc を持たないので reused は 0。数え: compiles = 焼きの呼びの
   回数(1 回の呼びで 1)・compiled-trees と stored は木ごと・rebuilt = 木ごとに焼いた相対 path の一覧。"
  (<- trees tuple (options-of args "--tree"))
  (<- roots-texts tuple (options-of args "--roots"))
  (<- inherits tuple (options-of args "--inherit"))
  (<- entries-text (| str None) (option-of args "--entries"))
  (val entries (if entries-text (tuple (.split entries-text ",")) #()))
  ;; 木ごとの引数の揃え方は本物の道具と同じ(--roots は木ごとに 1 つ)— 揃わない命令は翻訳の誤りなので名指しで落とす。
  (when (or (not trees) (!= (len roots-texts) (len trees)))
    (raise (ValueError (.format "台本が知らない形: --tree と --roots の数が揃わない: {}" args))))
  (<- (bump {"compiles" 1 "entries" (list entries)}))
  (var lines #())
  (var stored 0)
  (var rebuilt 0)
  (for [#(i tree) (enumerate trees)]
    (val roots (tuple (.split (get roots-texts i) ",")))
    (<- sources tuple (sources-under tree))
    (val under-roots (lfor p sources
                           :if (any (gfor r roots (or (= r ".") (.startswith p (.format "{}/{}/" tree r)))))
                           p))
    (var fresh #())
    (var tree-stored 0)
    (when under-roots
      (for [p sources]
        (val rel (cut p (+ (len tree) 1) None))
        (<- text str (read-or-empty p))
        (<- mark str (store-mark rel text))
        (<- seen str (read-or-empty mark))
        (if seen
            (:= tree-stored (+ tree-stored 1))
            (do (<- (write-file mark "1"))
                (:= fresh (+ fresh #(rel)))))))
    (<- (bump {"compiled-trees" [tree (list roots)] "stored" tree-stored "rebuilt" [tree (list fresh)]}))
    (:= stored (+ stored tree-stored))
    (:= rebuilt (+ rebuilt (len fresh)))
    (:= lines (+ lines #((.format "tree={} stored={} rebuilt={} reused=0 failed=0 problem={}" tree tree-stored (len fresh)
                                  (if under-roots "-" "木に焼くべき source が 1 つも無い"))))))
  (val carry-lines (if (any inherits)
                       #((.format "写し元の木から引き継いだ .pyc: carried={} trusted={} checked={} carry_s={:.2f}"
                                  stored stored 0 BAKE-CARRY-SECONDS))
                       #()))
  (val total (.format "stored={} rebuilt={} reused=0 failed=0 compile_s={} closure_s={} scan_s={}" stored rebuilt
                      BAKE-COMPILE-SECONDS BAKE-CLOSURE-SECONDS BAKE-SCAN-SECONDS))
  (val jobs (.format "bake_jobs={} asked_jobs={} room_mib=- child_mib=320" BAKE-JOBS BAKE-JOBS))
  (ProcessOutcome :stdout "" :stderr (.join "" (gfor line (+ #(jobs) carry-lines lines #(total)) (+ line "\n")))
                  :exit-code (if (any (gfor line lines (not (.endswith line "problem=-")))) 1 0)))


(defk uv-probe [world args]
  {:pre [(: world EnvWorld) (: args tuple)] :post [(: % ProcessOutcome)]}
  "uv run … hy -c <確かめ> <根>… に答える: 根の最上位の名のうち lock の第三者の package の名と重なる物を「根の外に解けた」とする。"
  (<- pdir str (required-option-of args "--project"))
  (val roots (cut args (+ (.index args "-c") 2) None))
  (<- lock str (read-or-empty (posixpath.join pdir "uv.lock")))
  (<- lines tuple (lock-lines lock))
  (val third (frozenset (gfor #(_ tops) lines t tops t)))
  (var misplaced [])
  (for [root roots]
    (<- names frozenset (top-names root))
    (.extend misplaced (sorted (& names third))))
  (ProcessOutcome :stdout (+ (json.dumps {"childProtocol" world.child-protocol "misplaced" misplaced "entryPlace" world.entry-place}) "\n")
                  :stderr "" :exit-code 0))


(defk uv-script [world commands request]
  {:pre [(: world EnvWorld) (: commands tuple) (: request RunProcess)] :post [(: % ProcessOutcome)]}
  "翻訳が出す uv の命令(sync・build・pip install・run)に世界から答える台本。"
  (val args (tuple request.argv))
  (val verb (if (> (len args) 1) (get args 1) ""))
  (<- answer ProcessOutcome
      (match verb
        "sync" (do (<- environment (| str None) (env-value request "UV_PROJECT_ENVIRONMENT"))
                   (uv-sync world args environment))
        "build" (uv-build world request)
        "pip" (uv-pip args)
        "run" :if (in "-c" args) (uv-probe world args)
        "run" (uv-compile args)
        _ (ProcessOutcome :stdout "" :stderr (.format "uv の台本が知らない形: {}\n" args) :exit-code 2)))
  answer)


;; --- 組み立て -----------------------------------------------------------------------------

(defhandler world-settings-reader [#^ dict settings]
  ;; 引数に残す理由: 設定は世界の宣言ごとに違う値(模擬の世界そのもの)。
  ;; 翻訳の設定(runtime-env.*)の Ask にだけ答え、他の鍵は外へ通す — 同じ組の内側で走る task の Ask(実行先の reader が答える)を取らない。
  (Ask [key] :when (in key settings)
    (resume (get settings key))))



(defk world-settings [world]
  {:pre [(: world EnvWorld)] :post [(: % dict)] :tags {:context "runtime-env" :role "entry"}}
  "翻訳の設定(runtime-env.*): 鍵の表 = 世界の remote の url から unlisted を除いた物(鍵なし)。"
  {"runtime-env.state" STATE-DIR
   "runtime-env.shared" STATE-DIR
   "runtime-env.uv-cache" (+ STATE-DIR "/uv-cache")
   "runtime-env.repo-keys" (dfor r world.remotes :if (not-in r.url world.unlisted) r.url "")
   "runtime-env.code-prepare" CODE-PREPARE
   "runtime-env.uv" "uv"
   "runtime-env.progress" ""
   "runtime-env.notes" NOTES-PATH
   "runtime-env.tree-mount" world.tree-mount
   "runtime-env.tree-unmount" world.tree-unmount})


(defk world-files-of [world]
  {:pre [(: world EnvWorld)] :post [(: % MemoryFiles)] :tags {:context "runtime-env" :role "entry"}}
  "memory の置き場の初めの中身(state と world の dir・今の uv の失敗・今届かない url・空き・cgroup の memory の出来事の数え)。"
  (val failure world.uv-failure)
  (<- events str (cgroup-events-text 0))
  (MemoryFiles :dirs #(STATE-DIR WORLD-DIR "/proc" "/proc/self" CGROUP-DIR)
               :files (+ (if (is failure None)
                             #()
                             ;; 世界の file の JSON は UvFailure の欄そのまま(fault は StrEnum なので文字で書かれる)。
                             #((MemoryFile :path FAILURE-PATH :content (.encode (json.dumps (asdict failure))))))
                         #((MemoryFile :path UNREACHABLE-PATH :content (.encode (json.dumps (sorted world.unreachable))))
                           (MemoryFile :path MOUNT-TABLE :content (.encode world.mounts))
                           (MemoryFile :path CGROUP-EVENTS-PATH :content (.encode events)))
                         (if (is world.build-memory None)
                             #()
                             #((MemoryFile :path CGROUP-CURRENT-PATH :content (.encode (.format "{}\n" SIM-MEMORY-CURRENT)))
                               (MemoryFile :path CGROUP-PEAK-PATH :content (.encode (.format "{}\n" SIM-MEMORY-CURRENT))))))
               :free world.disk-free))


(defk env-world [world]
  {:pre [(: world EnvWorld)] :post [(: % list)] :tags {:context "runtime-env" :role "entry"}}
  "世界の宣言から、memory の置き場・台本の子 process・翻訳の設定・翻訳の handler の列(外側が先)を作る(外側に状態の置き場と時計が要る)。"
  (val script (ProcessScript :commands #((ScriptedCommand :name "git" :run (partial git-script world))
                                         (ScriptedCommand :name "tar" :run tar-script)
                                         (ScriptedCommand :name "uv" :run (partial uv-script world))
                                         (ScriptedCommand :name TREE-MOUNT-COMMAND :run (partial tree-mount-script world))
                                         (ScriptedCommand :name TREE-UNMOUNT-COMMAND :run tree-unmount-script))))
  (<- files MemoryFiles (world-files-of world))
  (<- settings dict (world-settings world))
  [(memory-file-handler files) (scripted-process-handler script) (world-settings-reader settings) env-translation])


;; --- 観測(筋書きが世界を読む) --------------------------------------------------------------------

(defk read-world-log []
  {:pre [] :post [(: % EnvWorldLog)]}
  "ここまでに世界に起きた事の回数と、準備の記録の行を読む。"
  (<- log dict (read-json LOG-PATH {}))
  (<- notes str (read-or-empty NOTES-PATH))
  (EnvWorldLog #** (dfor k LOG-FIELDS (.replace k "-" "_") (.get log k 0))
               :entries (tuple (.get log "entries" []))
               :compiled-trees (tuple (gfor #(tree roots) (.get log "compiled-trees" []) #(tree (tuple roots))))
               :rebuilt (tuple (gfor #(tree paths) (.get log "rebuilt" []) #(tree (tuple paths))))
               :diffed (tuple (gfor #(old new) (.get log "diffed" []) #(old new)))
               :notes (tuple (gfor line (.splitlines notes) :if line (.removeprefix line "env: ")))))


(defk world-files [prefix]
  {:pre [(: prefix str)] :post [(: % tuple)]}
  "置き場の prefix の下の file(絶対 path と中身の WorldFile・path の順)。"
  (<- store MemoryFiles (ReadMemoryFiles))
  (tuple (gfor f (sorted store.files :key (fn [f] f.path)) :if (.startswith f.path prefix)
               (WorldFile :path f.path :text (.decode f.content "utf-8" "replace")))))


(defk set-uv-failure [failure]
  {:pre [(: failure (| UvFailure None))] :post [(: % None)] :tags {:context "runtime-env" :role "foundation"}}
  "筋書きが走行の途中で以後の uv の失敗を差し替えるため(None = 失敗させない)。"
  (<- (write-json FAILURE-PATH (if (is failure None) None (asdict failure))))
  None)


(defk set-unreachable [urls]
  {:pre [(: urls frozenset)] :post [(: % None)] :tags {:context "runtime-env" :role "foundation"}}
  "筋書きが走行の途中で届かない url の列を差し替えるため(mirror が在る状態で届かなくなる筋を起こす)。"
  (<- (write-json UNREACHABLE-PATH (sorted urls)))
  None)
