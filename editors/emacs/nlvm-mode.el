;;; nlvm-mode.el --- Major mode for NoLimits 2 NLVM scripts -*- lexical-binding: t; -*-

;; NLVM is a Java subset, so derive from java-mode and let it handle
;; font-lock/indentation. Eglot starts nlvm-lsp for the buffer.

(define-derived-mode nlvm-mode java-mode "NLVM"
  "Major mode for NoLimits 2 NLVM scripts.")

(add-to-list 'auto-mode-alist '("\\.nlvm\\'" . nlvm-mode))

(with-eval-after-load 'eglot
  (add-to-list 'eglot-server-programs
               '(nlvm-mode . ("nlvm-lsp"))))

(provide 'nlvm-mode)
;;; nlvm-mode.el ends here
