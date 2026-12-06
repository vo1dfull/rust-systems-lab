# Security

sizehound reads disk images and file names that may come from strangers, so these count as security
bugs:

- a disk image that crashes it, hangs it, or makes it use unreasonable amounts of memory
- a file name that gets control codes through to the terminal
- anything that makes it write to the disk it is looking at, or run a program it should not

Please do not post a working exploit in public. Open an issue that says you have found something and
roughly where, without the details, and we will agree on a private way to share the rest.

Only the latest release gets fixes.
