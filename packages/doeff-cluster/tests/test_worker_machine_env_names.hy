;; worker の起動が機体の環境から 1 度読む名の表(worker/entry/main の MACHINE-ENV-NAMES)と、machine-env を読む所の揃いの検。
;;
;; 実例(2026-11-29): 11-12 に入れた CLI-KEPT-FILE-VAR(WORKER_CLI_KEPT_FILE)は、machine-env を作る名の一覧に入っておらず、機体が
;; 宣言しても machine-env に入らなかった。読み(cli-kept-file-of)はいつも空を読み、job の子の env に DOEFF_WORKER_CLI_KEPT_FILE が
;; 載らず、上に載る系が書く「clis に残す分」が一度も効かなかった(LOAD-DIR-VAR も同じ形で漏れていた)。読みの検は手で組んだ dict を
;; 渡していたので、一覧の漏れを見なかった。
;; 失敗ケース = main.hy の中で machine-env から名で読む所(.get machine-env <名>・get machine-env <名>・(in <名> machine-env))の名が
;; 表に無い。
(require doeff-hy.macros [deftest defhandler <- val])
(import re)
(import pathlib [Path])
(import hy)
(import doeff [with-handlers])
(import doeff_core_effects [EnvEntry ReadEnvironment])
(import doeff_cluster._worker.entry [main])
(import doeff_cluster._worker.entry.main [CLI-KEPT-FILE-CHILD-VAR MACHINE-ENV-NAMES cli-ceiling-environ machine-environment])

;; 機体の宣言(turns の天井と残す分の file)と、読みの表に無い名(子へ届いてはいけない)。
(val MACHINE {"WORKER_TURNS_LAYER_CEILING" "6G" "WORKER_TURNS_KEPT_FILE" "/run/upper/turns-kept-bytes" "UNREAD_NAME" "x"})


(defhandler machine-environ [#^ dict environ]
  {:tags {:context "doeff-cluster-test" :role "foundation"}}
  ;; 引数に残す理由: 機体の環境変数は筋書きごとの外の世界の形。
  ;; 機体の事実の読み(ReadEnvironment)に、表に在る名だけを答える(本番は worker の os.environ)。
  (ReadEnvironment [names]
    (resume (tuple (gfor name names :if (in name environ) (EnvEntry :name name :value (get environ name)))))))

(val SOURCE (/ (. (Path __file__) (resolve) parent parent) "src" "doeff_cluster" "_worker" "entry" "main.hy"))
;; 名で読む所の綴り。名は大文字の val(小文字の名 name・commit-var は読む所で組む名で、表の外)。
(val READ-FORMS #((re.compile r"\(\.get machine-env ([A-Z][A-Z0-9-]*)")
                  (re.compile r"\(get machine-env ([A-Z][A-Z0-9-]*)")
                  (re.compile r"\(env-value-of machine-env ([A-Z][A-Z0-9-]*)")
                  (re.compile r"\(in ([A-Z][A-Z0-9-]*) machine-env\)")))


(deftest test-every-name-read-from-machine-env-is-in-the-boot-read-table
  (val text (.read-text SOURCE :encoding "utf-8"))
  (val symbols (sorted (sfor form READ-FORMS found (.findall form text) found)))
  ;; 読む所が見つからない時は綴りの変わり — 検が空で通らないように止める。
  (assert (>= (len symbols) 20) symbols)
  (val missing (lfor symbol symbols
                     :setv value (getattr main (hy.mangle symbol))
                     :if (not-in value main.MACHINE-ENV-NAMES)
                     #(symbol value)))
  (assert (= missing []) missing))


(deftest test-the-kept-file-and-the-load-dir-are-read-at-boot
  ;; 漏れていた 2 つの名(正本と旧名)。
  (assert (in "WORKER_TURNS_KEPT_FILE" main.MACHINE-ENV-NAMES))
  (assert (in "WORKER_CLI_KEPT_FILE" main.MACHINE-ENV-NAMES))
  (assert (in "DOEFF_WORKER_LOAD_DIR" main.MACHINE-ENV-NAMES))
  ;; task の終わりの行の送り先は名の列(TASK-RECORD-ENV-NAMES)で machine-env から読む。
  (assert (<= (set main.TASK-RECORD-ENV-NAMES) (set main.MACHINE-ENV-NAMES)) main.TASK-RECORD-ENV-NAMES)
  (assert (= (len main.MACHINE-ENV-NAMES) (len (set main.MACHINE-ENV-NAMES))) main.MACHINE-ENV-NAMES))


(deftest test-a-declared-kept-file-reaches-the-job-children-through-the-boot-read
  ;; 起動と同じ道: 表の名で機体の環境を 1 度読み、その machine-env から子へ渡す env を作る。
  (<- machine-env dict (with-handlers [(machine-environ MACHINE)] (machine-environment MACHINE-ENV-NAMES)))
  (assert (not-in "UNREAD_NAME" machine-env) machine-env)
  (<- environ dict (cli-ceiling-environ machine-env))
  (assert (= (.get environ CLI-KEPT-FILE-CHILD-VAR) "/run/upper/turns-kept-bytes") environ))
