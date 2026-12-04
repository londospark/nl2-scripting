;;; emacs.el --- headless check for the NLVM Emacs mode -*- lexical-binding: t -*-
;;
;; Run from the repository root:
;;   emacs --batch -l tests/editors/emacs.el

(setq load-path (cons (expand-file-name "editors/emacs") load-path))
(require 'nlvm-mode)

(with-temp-buffer
  (setq buffer-file-name "/tmp/opencode/Test.nlvm")
  (insert "class A { bool b; }")
  (nlvm-mode)
  (princ (format "mode=%s parent=%s\n"
                 major-mode
                 (or (get major-mode 'derived-mode-parent) "none"))))

(princ (format "assoc=%s\n" (cdr (assoc "\\.nlvm\\'" auto-mode-alist))))

(require 'eglot nil t)
(princ (format "eglot=%s\n" (assoc 'nlvm-mode eglot-server-programs)))
