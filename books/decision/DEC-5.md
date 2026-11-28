---
id: "01a21c0d-8844-777d-ae4c-595e5527ebad"
key: "DEC-5"
rejected: ["A table of build systems in the code, as kondo has", "A configuration file inside the repository", "A build cache implemented by lanectl"]
serves: ["REQ-5"]
title: "A recipe is a value of the domain, built in for common build systems and changed in layered configuration"
---
A recipe is a named value: the marker files that detect it, its default resource class, the environment given to a build, the patterns of its heavy processes and of those that count as servers, its daemons and the commands that stop them, and its output directories with the marker file each must stand beside. lanectl has built-in recipes for Cargo, Gradle, .NET and Node. A workspace takes every recipe whose marker it contains, or the ones named on the command line, and their settings are combined.

Sharing a build cache is not the work of lanectl. The environment of a recipe hands the build to what the build system already has: a compiler cache wrapper, a remote build cache, a shared package directory.

Configuration is read in layers, later over earlier: the built-in defaults, the configuration file of the user, environment variables, command-line arguments. `lanectl config show --origin` prints each value in effect and the layer it came from. The location of the configuration file and of the state is decided by the code: a variable of lanectl, then the XDG variable, then the home directory, the same on every platform. A recipe of the first version holds what the first version uses (its marker files, its resource class and its environment); the patterns of heavy processes, the daemons and the output directories are added with the steps that use them.

With its output directories a recipe also says whether the time they were last written can be trusted to show a build (DEC-12). It is not trusted unless said so: only the built-in Cargo recipe is, because that was measured, and a layer of configuration that rewrites the output directories of a recipe must say it again for them.

Instead of output directories a recipe may name a tool that removes its output (DEC-12): a program by its absolute path, with its arguments and whether it is run for the workspace or for each place. A recipe has one or the other, never both, a layer of configuration replaces the whole of it, and a recipe with a tool has no clock, because lanectl has no directory of it to read the time from. Nothing inside a repository can name a tool, as nothing there can name a recipe.

A table in the code was rejected: a build system lanectl does not know would need a release. A configuration file inside the repository was rejected: a file that is committed would decide what is removed and where state is written outside the repository, for everyone who checks it out. A build cache of its own was rejected: the build systems have them, and they differ too much to hide behind one. A crate that looks up the directories of each platform was rejected: its dependencies carry a licence this project does not accept, and the same path on every platform is easier to document.
