;;; Tests for the per-machine choice of reader and the floor for free-space reads (ReadDiskFree, ReadDiskUsage -- os_file.hy).
;;;
;;;   - Choice of re-reader: macOS (Darwin) = darwin-volume-free (CoreFoundation's Opportunistic free space), Linux = None (statvfs free space as is).
;;;   - Floor: when the re-read has no answer, or its answer is smaller than the statvfs free space, the statvfs free space stays -- a re-read never measures smaller than now.
;;;   - Tests that call the real CoreFoundation run only on macOS (the Linux tests check the choice and the floor).
(require doeff-hy.macros [defk deftest <- val])
(import platform)
(import shutil)
(import types [SimpleNamespace])
(import doeff [with_handlers])
(import doeff_core_effects [ReadDiskFree ReadDiskUsage DiskUsage])
(import doeff_core_effects [os-file-handler]
        doeff_core_effects._os_file :as os-file-module
        doeff_core_effects._os_file [free-reader-for reread-free])
(import doeff_core_effects._darwin_volume [darwin-volume-free])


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


(defk must-not-reread [probe]
  {:pre [(: probe str)] :post [(: % None)] :tags {:context "file-test" :role "program"}}
  "Guard re-reader used by tests to assert non-Darwin platforms never call darwin-volume-free."
  (raise (AssertionError f"unexpected darwin-volume-free call for {probe}")))


(deftest test-the-free-reader-follows-the-machine
  ;; macOS re-reads with CoreFoundation's free space; Linux and unknown machines do not re-read (statvfs free space as is).
  (<- mac (free-reader-for "Darwin"))
  (<- linux (free-reader-for "Linux"))
  (<- other (free-reader-for "Windows"))
  (<- unknown (free-reader-for "UnknownOS"))
  (assert (= mac "darwin-volume-free") mac)
  (assert (is linux None) linux)
  (assert (is other None) other)
  (assert (is unknown None) unknown))


(deftest test-the-reread-keeps-the-statvfs-floor [monkeypatch]
  ;; Floor 5 (statvfs free space): Linux/Windows/unknown skip re-read = 5; Darwin large answer 9 = 9, small answer 2 = 5, no answer = 5.
  (.setattr monkeypatch os-file-module "darwin_volume_free" must-not-reread)
  (<- linux int (reread-free "/v" 5 "Linux"))
  (<- windows int (reread-free "/v" 5 "Windows"))
  (<- unknown int (reread-free "/v" 5 "UnknownOS"))
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-nine)
  (<- larger int (reread-free "/v" 5 "Darwin"))
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-two)
  (<- smaller int (reread-free "/v" 5 "Darwin"))
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-nothing)
  (<- missing int (reread-free "/v" 5 "Darwin"))
  (assert (= #(linux windows unknown larger smaller missing) #(5 5 5 9 5 5))
          #(linux windows unknown larger smaller missing)))


(deftest test-read-disk-free-follows-platform-branches [tmp-path monkeypatch]
  ;; Across platform branches: Linux and unknown platforms return statvfs free without calling darwin-volume-free; Darwin takes max(statvfs, darwin-volume-free).
  (defk darwin-answers-seventy-five [probe]
    {:pre [(: probe str)] :post [(: % int)] :tags {:context "file-test" :role "program"}}
    75)
  (defk darwin-answers-twenty [probe]
    {:pre [(: probe str)] :post [(: % int)] :tags {:context "file-test" :role "program"}}
    20)
  (.setattr monkeypatch os-file-module.shutil "disk_usage" (fn [_] (SimpleNamespace :total 100 :free 40)))
  (.setattr monkeypatch os-file-module "darwin_volume_free" must-not-reread)
  (.setattr monkeypatch platform "system" (fn [] "Linux"))
  (<- linux-free int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (.setattr monkeypatch platform "system" (fn [] "UnknownOS"))
  (<- unknown-free int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (.setattr monkeypatch platform "system" (fn [] "Darwin"))
  (.setattr monkeypatch os-file-module "darwin_volume_free" darwin-answers-seventy-five)
  (<- darwin-larger int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (.setattr monkeypatch os-file-module "darwin_volume_free" darwin-answers-twenty)
  (<- darwin-smaller int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (.setattr monkeypatch os-file-module "darwin_volume_free" answers-nothing)
  (<- darwin-missing int (with_handlers [os-file-handler] (ReadDiskFree (str tmp-path))))
  (assert (= #(linux-free unknown-free darwin-larger darwin-smaller darwin-missing) #(40 40 75 40 40))
          #(linux-free unknown-free darwin-larger darwin-smaller darwin-missing)))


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
