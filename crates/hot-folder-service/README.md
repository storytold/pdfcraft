# PdfCraft Hot Folder service host

This library provides service registration and lifecycle control for a future
Hot Folder worker. Linking it does not install a service or start a worker.
Callers must supply the worker and keep service administration opt-in.

Windows registration belongs to the MSI. The host checks the process account
before invoking the worker and refuses LocalSystem or an unverifiable identity.
Linux and macOS registration require a named non-root account. Other platforms
return an unsupported error. The worker must honor the stop flag so the service
can finish shutdown.

Unit tests exercise generated service definitions and input validation without
installing services. `service_probe` is a synthetic worker for packaging tests.
