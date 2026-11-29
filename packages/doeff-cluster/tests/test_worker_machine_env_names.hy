;; worker の起動が機体の環境から 1 度読む名の表(worker/entry/main の MACHINE-ENV-NAMES)と、machine-env を読む所の揃いの検。
;;
;; 実例(2026-11-29): 11-12 に入れた CLI-KEPT-FILE-VAR(WORKER_CLI_KEPT_FILE)は、machine-env を作る名の一覧に入っておらず、機体が
;; 宣言しても machine-env に入らなかった。読み(cli-kept-file-of)はいつも空を読み、job の子の env に DOEFF_WORKER_CLI_KEPT_FILE が
;; 載らず、上に載る系が書く「clis に残す分」が一度も効かなかった(LOAD-DIR-VAR も同じ形で漏れていた)。読みの検は手で組んだ dict を
;; 渡していたので、一覧の漏れを見なかった。
;; 失敗ケース = main.hy の中で machine-env から名で読む所(.get machine-env <名>・get machine-env <名>・(in <名> machine-env))の名が
;; 表に無い。
(require doeff-hy.macros [deftest val])
(import re)
(import pathlib [Path])
(import hy)
(import doeff_cluster._worker.entry [main])

(val SOURCE (/ (. (Path __file__) (resolve) parent parent) "src" "doeff_cluster" "_worker" "entry" "main.hy"))
;; 名で読む所の綴り。名は大文字の val(小文字の名 name・commit-var は読む所で組む名で、表の外)。
(val READ-FORMS #((re.compile r"\(\.get machine-env ([A-Z][A-Z0-9-]*)")
                  (re.compile r"\(get machine-env ([A-Z][A-Z0-9-]*)")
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
  ;; 漏れていた 2 つの名。
  (assert (in "WORKER_CLI_KEPT_FILE" main.MACHINE-ENV-NAMES))
  (assert (in "DOEFF_WORKER_LOAD_DIR" main.MACHINE-ENV-NAMES))
  ;; task の終わりの行の送り先は名の列(TASK-RECORD-ENV-NAMES)で machine-env から読む。
  (assert (<= (set main.TASK-RECORD-ENV-NAMES) (set main.MACHINE-ENV-NAMES)) main.TASK-RECORD-ENV-NAMES)
  (assert (= (len main.MACHINE-ENV-NAMES) (len (set main.MACHINE-ENV-NAMES))) main.MACHINE-ENV-NAMES))
