-- Terminal's RGB properties reflect the actual tab, including OSC changes.
on readPalette(t)
    tell application id "com.apple.Terminal"
        return {normal text color of t, background color of t, cursor color of t}
    end tell
end readPalette

on awaitText(t, dev, marker, attempts)
    tell application id "com.apple.Terminal"
        repeat attempts times
            if (tty of t) is not dev then error "Test tab changed"
            if (history of t) contains marker then return
            delay 0.05
        end repeat
        error "Terminal.app timed out waiting for " & marker
    end tell
end awaitText

-- Some profiles close the window automatically. Never close another tab,
-- even if a subsequent window has reused the same TTY.
on cleanup(t, dev, previous)
    tell application id "com.apple.Terminal"
        repeat 100 times
            if not (exists t) then return
            if (tty of t) is not dev then return
            if not (busy of t) then exit repeat
            delay 0.1
        end repeat
        repeat with wid in (get id of windows)
            set n to contents of wid
            if n is not missing value and n is not in previous then
                set w to window id n
                if (count of tabs of w) is 1 and (tty of tab 1 of w) is dev then
                    if not (busy of t) and (history of t contains "TEST-READY") then close w
                    return
                end if
            end if
        end repeat
    end tell
end cleanup

on run argv
    set root to quoted form of item 1 of argv
    set binary to quoted form of item 2 of argv
    -- The wrapper stays alive after Theseus so we can measure the same
    -- terminal again. Split markers so the echoed command cannot match them.
    set runner to "cd -q -- \"$1/project\" || exit 1; " & ¬
        "export HOME=$1 ZDOTDIR=$1 USER=tester SHELL=/bin/zsh; unset NO_COLOR; " & ¬
        "print TEST-'READY'; read -t 5 -r start || exit 1; " & ¬
        "/usr/bin/perl -e 'alarm 10; exec @ARGV' \"$2\"; " & ¬
        "print TEST-'RETURNED'-$?; read -t 2 -r finish"
    tell application id "com.apple.Terminal"
        with timeout of 10 seconds
            set previous to get id of windows
            set t to do script ("exec /bin/zsh -f -c " & quoted form of runner & " test " & root & " " & binary)
            set dev to tty of t
            try
                my awaitText(t, dev, "TEST-READY", 200)
                set original to my readPalette(t)
                do script "start" in t
                my awaitText(t, dev, "tester project>", 120)
                if (custom title of t) is not "project" then error "Unexpected Theseus title"
                repeat 40 times
                    set themed to my readPalette(t)
                    if item 1 of themed is not item 1 of original and item 2 of themed is not item 2 of original and item 3 of themed is not item 3 of original then exit repeat
                    delay 0.05
                end repeat
                if (tty of t) is not dev then error "Test tab changed"
                do script "/exit" in t
                my awaitText(t, dev, "TEST-RETURNED-0", 60)
                set restored to my readPalette(t)
                if (custom title of t) is "project" then error "Theseus left its title behind"
                do script "finish" in t
                log {"Before", original, "During", themed, "After", restored}
                repeat with i from 1 to 3
                    if item i of themed is item i of original then error "No change for OSC " & (9 + i)
                    if item i of restored is not item i of original then error "Not restored for OSC " & (9 + i)
                end repeat
            on error reason number code
                my cleanup(t, dev, previous)
                error reason number code
            end try
            my cleanup(t, dev, previous)
        end timeout
    end tell
end run
