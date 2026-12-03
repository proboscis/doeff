;; 版の準備の commit 1 つの fetch(env_translation の fetch-commit)を、本物の git と tmp の下の本物の repo で確かめる検。
;;
;; 実例(2026-11-17): commit を指す fetch(git fetch origin <sha>)は mirror の ref を動かさない。git の交渉は手元の ref の先を have に
;; 出すので、mirror の ref が古いまま(最後に clone か全部の head を取った時)だと、fetch の度にその時からの歴史を全部取り直した
;; (1 回 65 MB・HDD の上で 10〜20 分 — 日が進むほど重くなる)。直し = 取った commit を ref(FETCHED-REF)で指す。
;; 筋: mirror を古い commit で clone した後に、remote に大きな file を持つ commit A とその子の小さな commit B を足す。A を取り、
;; 次に B を取る。2 回目の fetch は A より後の分だけを取る(準備の記録の行の objects と bytes が小さい)。
;; 反例 = 直す前の形(FETCHED-REF を書かない)は、2 回目が A の大きな file を取り直して赤。
(require doeff-hy.macros [defk deftest <- val])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import hashlib)
(import os)
(import re)
(import subprocess)
(import pathlib [Path])
(import doeff [with-handlers])
(import doeff_core_effects [os-file-handler reader state subprocess-handler])
(import doeff_time [sync-time-handler])
(import doeff_cluster [env-translation])
(import doeff_cluster._worker.intent.env_prepare_model [EnsureMirror FetchCommit MirrorReady FetchState])

;; A の file の数と 1 つの byte(圧縮の効かない乱数)。git は 100 objects 未満の fetch の pack を loose の object へ解き、手元に在る object は
;; 書かないので、取り直しを量で見るには取り直す object を 100 を越えさせる(越えた pack はそのまま残り、大きさが取った量になる)。
(val BIG-FILES 150)
(val FILE-BYTES (* 16 1024))
(val BIG-BYTES (* BIG-FILES FILE-BYTES))
(val FETCH-LINE (re.compile r"env: fetch: mirror=\S+ ref=(\S+) code=0 objects=(\d+) bytes=(\d+) seconds="))


(defk sh [cwd #* argv]
  {:pre [(: cwd Path) (: argv tuple)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "program"}}
  "git を cwd で起こし、標準出力を返すため(失敗は検の失敗)。"
  (val env (| (dict os.environ) {"GIT_AUTHOR_NAME" "t" "GIT_AUTHOR_EMAIL" "t@example.com" "GIT_COMMITTER_NAME" "t"
                                 "GIT_COMMITTER_EMAIL" "t@example.com" "GIT_CONFIG_GLOBAL" "/dev/null" "GIT_CONFIG_NOSYSTEM" "1"}))
  (. (subprocess.run #("git" #* argv) :cwd cwd :env env :check True :capture-output True :text True) stdout))


(defk committed-many [origin count size]
  {:pre [(: origin Path) (: count int) (: size int)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "program"}}
  "origin に乱数の file を count 個置いて commit し、sha を返すため。"
  (for [i (range count)]
    (.write-bytes (/ origin (.format "big-{}.bin" i)) (os.urandom size)))
  (<- (sh origin "add" "-A"))
  (<- (sh origin "commit" "-q" "-m" "big"))
  (<- head str (sh origin "rev-parse" "HEAD"))
  (.strip head))


(defk committed [origin name data]
  {:pre [(: origin Path) (: name str) (: data bytes)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "program"}}
  "origin に file name を data で置いて commit し、sha を返すため。"
  (.write-bytes (/ origin name) data)
  (<- (sh origin "add" name))
  (<- (sh origin "commit" "-q" "-m" name))
  (<- head str (sh origin "rev-parse" "HEAD"))
  (.strip head))


(defk settings-of [state-dir notes]
  {:pre [(: state-dir Path) (: notes Path)] :post [(: % dict)] :tags {:context "doeff-cluster-test" :role "program"}}
  "env-translation の設定(Ask の答え)を作るため。"
  {"runtime-env.state" (str state-dir) "runtime-env.shared" (str state-dir) "runtime-env.uv-cache" (str (/ state-dir "uv-cache"))
   "runtime-env.repo-keys" {} "runtime-env.code-prepare" "" "runtime-env.uv" "uv" "runtime-env.progress" ""
   "runtime-env.notes" (str notes) "runtime-env.tree-mount" "" "runtime-env.tree-unmount" ""})


(deftest test-a-second-commit-fetch-takes-only-what-came-after-the-first [tmp-path]
  (val origin (/ tmp-path "origin"))
  (.mkdir origin)
  (<- (sh origin "init" "-q" "-b" "main"))
  (<- (sh origin "config" "uploadpack.allowAnySHA1InWant" "true"))
  (<- (committed origin "seed.txt" b"seed\n"))
  (val url (.as-uri origin))
  (val state-dir (/ tmp-path "state"))
  (val notes (/ tmp-path "notes.log"))
  (.write-text notes "")
  (<- settings dict (settings-of state-dir notes))
  (val handlers [(state) (sync-time-handler) (reader settings) subprocess-handler os-file-handler env-translation])
  ;; mirror は seed の時に clone する(mirror の ref は seed を指したまま)。
  (<- ready MirrorReady (with-handlers handlers (EnsureMirror url)))
  (<- a str (committed-many origin BIG-FILES FILE-BYTES))
  (<- b str (committed origin "small.txt" b"small\n"))
  (<- first FetchState (with-handlers handlers (FetchCommit ready.path a)))
  (<- second FetchState (with-handlers handlers (FetchCommit ready.path b)))
  (assert (= #(first second) #(FetchState.FETCHED FetchState.FETCHED)) #(first second))
  (val lines (dfor m (gfor line (.splitlines (.read-text notes)) (FETCH-LINE.search line)) :if m
                   (.group m 1) #((int (.group m 2)) (int (.group m 3)))))
  (assert (= (set lines) #{a b}) (.read-text notes))
  (val a-bytes (get lines a 1))
  (val b-objects (get lines b 0))
  (val b-bytes (get lines b 1))
  (assert (>= a-bytes (// BIG-BYTES 2)) #("1 回目は A の file を取る" a-bytes))
  (assert (<= b-objects 3) #("2 回目は B の commit・木・blob だけを取る(A を have に出す)" b-objects (.read-text notes)))
  (assert (< b-bytes (// BIG-BYTES 8)) #("2 回目が A の file を取り直した(mirror の ref が古い have のまま)" b-bytes (.read-text notes))))


(deftest test-the-commit-fetch-runs-with-no-tags [tmp-path monkeypatch]
  ;; 実例(2026-11-24): commit 1 つの fetch が --no-tags を持たず、head 約 2 万本の repo の ref の広告(ls-refs)を毎回受け取って照合した
  ;; (静かな時 +1.15 秒)。本物の git の GIT_TRACE で、FetchCommit が打った fetch の命令に --no-tags が在り、remote の tag が mirror へ
  ;; 来ない事を確かめる。反例 = 直す前の形(--no-tags の無い fetch)は、trace の fetch の行に --no-tags が無く、tag v1 が mirror に来て赤。
  (val origin (/ tmp-path "origin"))
  (.mkdir origin)
  (<- (sh origin "init" "-q" "-b" "main"))
  (<- (sh origin "config" "uploadpack.allowAnySHA1InWant" "true"))
  (<- (committed origin "seed.txt" b"seed\n"))
  (val url (.as-uri origin))
  (val state-dir (/ tmp-path "state"))
  (val notes (/ tmp-path "notes.log"))
  (.write-text notes "")
  (<- settings dict (settings-of state-dir notes))
  (val handlers [(state) (sync-time-handler) (reader settings) subprocess-handler os-file-handler env-translation])
  (<- ready MirrorReady (with-handlers handlers (EnsureMirror url)))
  (<- a str (committed origin "a.txt" b"a\n"))
  (<- (sh origin "tag" "v1" a))
  (val trace (/ tmp-path "git-trace.log"))
  (.setenv monkeypatch "GIT_TRACE" (str trace))
  (<- fetched FetchState (with-handlers handlers (FetchCommit ready.path a)))
  (.delenv monkeypatch "GIT_TRACE")
  (assert (= fetched FetchState.FETCHED) fetched)
  (val fetches (lfor line (.splitlines (.read-text trace)) :if (and (in "built-in: git" line) (in " fetch " line)) line))
  (assert (and fetches (all (gfor line fetches (in "--no-tags" line)))) fetches)
  (<- tags str (sh (Path ready.path) "tag" "--list"))
  (assert (not-in "v1" tags) tags))
