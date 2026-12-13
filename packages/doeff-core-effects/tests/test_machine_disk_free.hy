;;; Tests for the per-machine choice and floor for free-space reads (ReadDiskFree, ReadDiskUsage -- os_file.hy) and analyzer closure.
;;;
;;;   - Non-Darwin platforms (Linux, Windows): return statvfs free space as is without calling darwin-volume-free.
;;;   - Darwin when darwin-volume-free returns None: keep statvfs free space as the floor.
;;;   - Darwin when darwin-volume-free returns smaller than statvfs free: keep statvfs free space as the floor (returns larger when Darwin reports more).
;;;   - shutil.disk_usage raising OSError: return FileFailed on both Linux and Darwin.
;;;   - Analyzer closure: os-file-handler and offloaded-file-handler clauses for ReadDiskFree and ReadDiskUsage close with zero unresolved calls.
(require doeff-hy.macros [defk deftest <- val])
(import importlib.util)
(import pathlib [Path])
(import platform)
(import shutil)
(import sys)
(import types [SimpleNamespace])
(import doeff [with_handlers])
(import doeff_core_effects [ReadDiskFree ReadDiskUsage DiskUsage FileFailed])
(import doeff_core_effects [os-file-handler offloaded-file-handler scheduled]
        doeff_core_effects._os_file :as os-file-module)
(import doeff_core_effects._os_file [reread-free])
(import doeff_core_effects._darwin_volume [darwin-volume-free])

(when (is (importlib.util.find_spec "doeff_effect_analyzer") None)
  (.insert sys.path 0 (str (/ (get (. (.resolve (Path __file__)) parents) 2) "doeff-effect-analyzer" "python"))))

(import doeff_effect_analyzer [AnalyzeHandler AnalyzeProgram CheckCoverage Coverage FoldCarried HandlerEffects ProgramEffects effect-analysis])


(defk answers-nine [probe]
  {:pre [(: probe str)] :post [(: % int)] :tags {:context "file-test" :role "program"}}
  "To answer, in place of the re-reader, a free space 9 larger than the statvfs free space (the floor) (the answer that counts the space macOS can free)."
  9)


(defk answers-two [probe]
  {:pre [(: probe str)] :post [(: % int)] :tags {:context "file-test" :role "program"}}
  "To answer, in place of the re-reader, a free space 2 smaller than the floor."
  2)


(defk answers-nothing [probe]
  {:pre [(: probe str)] :post [(: % None)] :tags {:context "file-test" :role "program"}}
  "To return, in place of the re-reader, no answer (a volume that does not answer the key, or a CoreFoundation refusal)."
  None)


(defk answers-refused [probe]
  {:pre [(: probe str)] :post [(: % None)] :tags {:context "file-test" :role "program"}}
  "To fail the test if darwin-volume-free is called on a non-Darwin platform."
  (raise (AssertionError (.format "darwin-volume-free called for {}" probe))))


(defk disk-reads [path]
  {:pre [(: path str)] :post [(: % tuple)] :tags {:context "file-test" :role "program"}}
  "To emit ReadDiskFree and ReadDiskUsage."
  (<- free (ReadDiskFree path))
  (<- usage (ReadDiskUsage path))
  #(free usage))


(defk disk-reads-under-os [path]
  {:pre [(: path str)] :post [(: % tuple)] :tags {:context "file-test" :role "program"}}
  "To emit ReadDiskFree and ReadDiskUsage under os-file-handler for analyzer closure verification."
  (<- answer tuple (with_handlers [os-file-handler] (disk-reads path)))
  answer)


(defk disk-reads-offloaded [path]
  {:pre [(: path str)] :post [(: % tuple)] :tags {:context "file-test" :role "program"}}
  "To emit ReadDiskFree and ReadDiskUsage under scheduled and offloaded-file-handler for analyzer closure verification."
  (<- answer tuple (with_handlers [scheduled os-file-handler offloaded-file-handler] (disk-reads path)))
  answer)


(deftest test-the-reread-keeps-the-statvfs-floor [monkeypatch]
  ;; Floor 5 (statvfs free space): non-Darwin skips darwin-volume-free = 5; Darwin large answer 9 = 9, small answer 2 = 5, no answer = 5.
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-refused)
  (<- linux int (reread-free "/v" 5 "Linux"))
  (<- other int (reread-free "/v" 5 "Windows"))
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-nine)
  (<- larger int (reread-free "/v" 5 "Darwin"))
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-two)
  (<- smaller int (reread-free "/v" 5 "Darwin"))
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-nothing)
  (<- missing int (reread-free "/v" 5 "Darwin"))
  (assert (= #(linux other larger smaller missing) #(5 5 9 5 5)) #(linux other larger smaller missing)))


(deftest test-disk-free-and-usage-defaults-and-fallbacks-under-both-platforms [tmp-path monkeypatch]
  (val fake-usage (SimpleNamespace :total 100 :used 95 :free 5))
  (.setattr monkeypatch shutil "disk_usage" (fn [probe] fake-usage))
  ;; 1. Non-Darwin (Linux and unknown platforms) return statvfs free as is without calling darwin-volume-free.
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-refused)
  (for [plat #("Linux" "UnknownOS")]
    (.setattr monkeypatch platform "system" (fn [[p plat]] p))
    (<- non-darwin-free int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
    (<- non-darwin-usage DiskUsage (with_handlers [os-file-handler] (ReadDiskUsage (str tmp-path))))
    (assert (= non-darwin-free 5) #(plat non-darwin-free))
    (assert (= non-darwin-usage (DiskUsage :total 100 :free 5)) #(plat non-darwin-usage)))
  ;; 2. Darwin when darwin-volume-free returns None keeps statvfs free.
  (.setattr monkeypatch platform "system" (fn [] "Darwin"))
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-nothing)
  (<- darwin-none-free int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (<- darwin-none-usage DiskUsage (with_handlers [os-file-handler] (ReadDiskUsage (str tmp-path))))
  (assert (= darwin-none-free 5) darwin-none-free)
  (assert (= darwin-none-usage (DiskUsage :total 100 :free 5)) darwin-none-usage)
  ;; 3. Darwin when darwin-volume-free returns smaller (< statvfs free) keeps statvfs free; larger (> statvfs free) uses reread.
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-two)
  (<- darwin-small-free int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (<- darwin-small-usage DiskUsage (with_handlers [os-file-handler] (ReadDiskUsage (str tmp-path))))
  (assert (= darwin-small-free 5) darwin-small-free)
  (assert (= darwin-small-usage (DiskUsage :total 100 :free 5)) darwin-small-usage)
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-nine)
  (<- darwin-large-free int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (<- darwin-large-usage DiskUsage (with_handlers [os-file-handler] (ReadDiskUsage (str tmp-path))))
  (assert (= darwin-large-free 9) darwin-large-free)
  (assert (= darwin-large-usage (DiskUsage :total 100 :free 9)) darwin-large-usage)
  ;; 4. shutil.disk_usage raising OSError returns FileFailed on both Linux and Darwin.
  (defn fail-disk-usage [probe] (raise (OSError 5 "I/O error")))
  (.setattr monkeypatch shutil "disk_usage" fail-disk-usage)
  (for [plat #("Linux" "Darwin")]
    (.setattr monkeypatch platform "system" (fn [[p plat]] p))
    (<- failed-free FileFailed (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
    (<- failed-usage FileFailed (with_handlers [os-file-handler] (ReadDiskUsage (str tmp-path))))
    (assert (isinstance failed-free FileFailed) #(plat failed-free))
    (assert (isinstance failed-usage FileFailed) #(plat failed-usage))))


(deftest test-read-disk-free-and-usage-handlers-close-in-analyzer
  ;; Verify both handler clause analysis and program coverage over ReadDiskFree and ReadDiskUsage leave 0 unresolved calls.
  (val fold (FoldCarried :declared True))
  (for [handler #(os-file-handler offloaded-file-handler)]
    (<- analyzed HandlerEffects ((effect-analysis) (AnalyzeHandler handler)))
    (assert analyzed.known analyzed)
    (assert (= analyzed.unresolved #()) analyzed.unresolved)
    (val disk-clauses (lfor c analyzed.clauses :if (in c.handles #(ReadDiskFree ReadDiskUsage)) c))
    (assert (= (len disk-clauses) 2) disk-clauses)
    (for [c disk-clauses]
      (assert (= c.emits.unresolved #()) #(c.handles c.emits.unresolved))))
  (for [prog #(disk-reads-under-os disk-reads-offloaded)]
    (<- report ProgramEffects ((effect-analysis) (AnalyzeProgram prog)))
    (<- coverage Coverage ((effect-analysis) (CheckCoverage report :fold fold)))
    (assert (= coverage.gaps #()) coverage.gaps)
    (assert (= coverage.unknown-handlers #()) coverage.unknown-handlers)
    (assert (= coverage.unresolved #()) coverage.unresolved)))


(deftest test-linux-reads-the-statvfs-free-as-before [tmp-path]
  {:skip-if (!= (platform.system) "Linux") :skip-reason "the statvfs-as-is read is a test for Linux machines"}
  ;; Linux real answer: a nonexistent path is measured at its existing parent, and the free space is the same file-system value as the statvfs free space (the total is the statvfs total itself).
  (<- usage DiskUsage (with_handlers [os-file-handler] (ReadDiskUsage (str (tmp-path.joinpath "missing" "deeper")))))
  (val statvfs (shutil.disk-usage tmp-path))
  (assert (= usage.total statvfs.total) #(usage statvfs))
  (assert (<= 0 usage.free usage.total) usage))


(deftest test-the-mac-reads-the-opportunistic-free [tmp-path]
  {:skip-if (!= (platform.system) "Darwin") :skip-reason "the CoreFoundation free-space key can be read only on macOS"}
  ;; macOS real answer: CoreFoundation answers the Opportunistic free space as a positive number smaller than the total, and the free space of ReadDiskFree and ReadDiskUsage is also within the total.
  (val statvfs (shutil.disk-usage tmp-path))
  (<- answered (darwin-volume-free (str tmp-path)))
  (<- free int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (<- usage DiskUsage (with_handlers [os-file-handler] (ReadDiskUsage (str tmp-path))))
  (assert (and (isinstance answered int) (< 0 answered statvfs.total)) #(answered statvfs))
  (assert (< 0 free statvfs.total) #(free statvfs))
  (assert (< 0 usage.free usage.total) usage))
