=======
whipsaw
=======

----------------------------------------------------
A CD ripping utility focusing on accuracy over speed
----------------------------------------------------

:Author: Louis-Philippe Véronneau
:Date: 2020
:Manual section: 1

Synopsis
========

| whipsaw [**subcommand**]
| whipsaw [**-R**] [**-v**] [**-h**] [**-e** *{never failure success always}*] [**-c** *{true false}*]

Description
===========

| **whipsaw** is a CD ripping utility focusing on accuracy over speed that
| supports multiple features. As such, **whipsaw**:

|

| * Detects correct read offset (in samples)
| * Detects whether ripped media is a CD-R
| * Has ability to defeat cache of drives
| * Performs Test & Copy rips
| * Verifies rip accuracy using the AccurateRip database
| * Looks up metadata on MusicBrainz, FreeDB and Discogs, and in CD-Text
| * Finds cover art
| * Supports reading the pre-emphasis flag embedded into some CDs (and
|   correctly tags the resulting rip)
| * Detects and rips non digitally silent Hidden Track One Audio (HTOA)
| * Provides batch ripping capabilities
| * Provides templates for file and directory naming
| * Encodes to FLAC, WAV, ALAC, MP3, Opus, Vorbis or AAC

Options
=======

| **-h** | **--help**
|     Show this help message and exit

| **-e** | **--eject**  *never failure success always*
|     When to eject disc (default: success)

| **-c** | **--drive-auto-close** *true false*
|     Whether to auto close the drive's tray before reading a CD
|     (default: true)

| **-R** | **--record**
|     Record API requests for playback

| **-v** | **--version**
|     Show version information

Subcommands
===========

**whipsaw** gives you a tree of subcommands to work with, namely:

|

| * accurip
| * cd
| * drive
| * image
| * mblookup
| * offset

| For more details on these subcommands, see their respective man pages.

Configuration
=============

The configuration file is *~/.config/whipsaw/whipsaw.conf*, or
*whipsaw/whipsaw.conf* in the directory **XDG_CONFIG_HOME** names. It has
sections with *key = value* lines. A ``#`` or ``;`` at the start of a line, or a
``;`` after a space, begins a comment. Every setting has a default, given in
parentheses below.

[encoding]
    :format: flac, wav, alac, mp3, opus, vorbis or aac (flac)
    :flac_compression_level: 0 to 12 (8)
    :mp3_quality: variable bit rate quality, from 0, the best, to 9 (0)
    :opus_bitrate: bit rate (320k)
    :aac_bitrate: bit rate (320k)

[cover_art]
    :chain: sources to try, in order (caa_release, caa_release_group, itunes,
        fanarttv, discogs, lastfm)
    :max_dimension: larger pictures are scaled down to this many pixels (1200)
    :format: jpeg or png (jpeg)

[art:SOURCE]
    :enabled: whether to use this source (true, but false for lastfm)
    :api_key: key for fanarttv or lastfm, which are skipped without one
    :token: token for discogs, which is skipped without one

[metadata]
    :cdtext_fallback: use CD-Text if nothing else knows the disc (true)

[metadata:discogs]
    :token: token for the searches done with **--search**

[musicbrainz]
    :server: MusicBrainz server (https://musicbrainz.org)

[main]
    :path_filter_dot: replace a dot at the start of a file name (true)
    :path_filter_posix: replace characters POSIX doesn't allow (true)
    :path_filter_vfat: replace characters VFAT doesn't allow (false)
    :path_filter_whitespace: replace whitespace (false)
    :path_filter_printable: replace everything but printable ASCII (false)

[drive:...]
    Written by **whipsaw offset find** and **whipsaw drive analyze**.

    :read_offset: read offset of the drive, in samples
    :defeats_cache: whether cd-paranoia can defeat the drive's cache

The defaults of command-line options can be changed in sections named after the
command, with underscores instead of dashes in the names of options (**--force-overread** is
*overread* there)::

    [whipsaw]
    eject = never

    [whipsaw.cd.rip]
    output_directory = ~/Music/rips
    cover_art = complete
    unknown = true

Environment
===========

:WHIPSAW_DEBUG: how much to log: DEBUG, INFO (default), WARNING, ERROR or
    CRITICAL
:WHIPSAW_LOGFILE: write log messages to this file instead of standard error
:WHIPSAW_COLOR_LOG: color log messages if this is set

Bugs
====

| Bugs can be reported to your distribution's bug tracker or upstream
| at https://github.com/luftwafflezz/whipsaw/issues.

See Also
========

whipsaw-accurip(1), whipsaw-cd(1), whipsaw-drive(1), whipsaw-image(1),
whipsaw-mblookup(1), whipsaw-offset(1)
