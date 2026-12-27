//go:build !nogui

package gui

import (
	"context"
	"fmt"
	"log"
	"os"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/wailsapp/wails/v3/pkg/application"
	"github.com/wailsapp/wails/v3/pkg/services/notifications"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/proc"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
)

// notifier is the system's notifications, started the first time an alert
// needs them rather than with the app: started with it, a Mac build that
// isn't a signed bundle, or a Linux desktop without a notification daemon,
// would stop the app from starting at all.
type notifier struct {
	once sync.Once
	ns   *notifications.NotificationService
	err  error
	h    *host
	// refused is the Mac's answer when asked this run was no: before it
	// is asked, not yet allowed and turned off read the same
	refused atomic.Bool
}

func (n *notifier) start() error {
	n.once.Do(func() {
		ns := notifications.New()
		// on the main thread, as the app would start it: Windows registers
		// its toast activator for the thread it is on
		if err := application.InvokeSyncWithError(func() error {
			return ns.ServiceStartup(context.Background(), application.ServiceOptions{})
		}); err != nil {
			n.err = err
			log.Println("notifications:", err)
			return
		}
		if runtime.GOOS == "linux" {
			_ = ns.RegisterNotificationCategory(clickCategory)
		}
		ns.OnNotificationResponse(func(r notifications.NotificationResult) {
			if v := clickView(runtime.GOOS, r.Response); v != "" {
				n.h.whenReady(func() { application.InvokeAsync(func() { n.h.ShowMain(v) }) })
			}
		})
		n.ns = ns
	})
	return n.err
}

// allowed asks for the system's leave to notify where it is asked for (the
// Mac, which asks once and then keeps the answer).
func (n *notifier) allowed() bool {
	if n.start() != nil {
		return false
	}
	if ok, err := n.ns.CheckNotificationAuthorization(); err == nil && ok {
		return true
	}
	ok, err := n.ns.RequestNotificationAuthorization()
	n.refused.Store(err == nil && !ok)
	return err == nil && ok
}

// problem is notifyProblem: why a notification wouldn't be seen.
func (n *notifier) problem() string {
	select {
	case <-n.h.ready:
	default:
		return "" // the app isn't running yet
	}
	if n.start() != nil {
		return "unavailable"
	}
	if !n.refused.Load() {
		return ""
	}
	if ok, err := n.ns.CheckNotificationAuthorization(); err == nil && !ok {
		return "denied"
	}
	return ""
}

// turnNotice is the id a turn's end is notified under, an alert's
// "magpie-alert-"; maskNotice a value masked for the first time, followed
// by its record's key and "-"
const (
	turnNotice = "magpie-turn-"
	maskNotice = "magpie-mask-"
)

func (n *notifier) send(title, body string) { n.sendAs("magpie-alert-", title, body) }

func (n *notifier) sendAs(kind, title, body string) {
	if !n.allowed() {
		return
	}
	o := notice(runtime.GOOS, fmt.Sprintf("%s%d", kind, time.Now().UnixNano()), title, body)
	send := n.ns.SendNotification
	if o.CategoryID != "" {
		send = n.ns.SendNotificationWithActions
	}
	if err := send(o); err != nil {
		log.Println("notifications:", err)
		// Windows' notification platform isn't there, or refuses it: show a
		// balloon whose words are handed in the environment, never as code
		if runtime.GOOS == "windows" {
			if err := showWindowsBalloon(title, body); err != nil {
				log.Println("notifications:", err)
			}
		}
	}
}

// linuxClick is the freedesktop action key a click on a notification's body
// invokes, and clickCategory gives an action that id. Wails reports an
// action of a category under its own id, and maps "default" to
// DefaultActionIdentifier only without one; it reports a Linux
// notification closed by the user, with its × or cleared from the list, as
// DefaultActionIdentifier too. Under clickCategory the two come back apart.
const linuxClick = "default"

var clickCategory = notifications.NotificationCategory{
	ID:      "magpie-click",
	Actions: []notifications.NotificationAction{{ID: linuxClick, Title: "Open"}},
}

// notifyWords is what a notification says of a title and body of any
// length: Windows refuses a toast past 5 KB.
func notifyWords(title, body string) (string, string) {
	return notifyText(title, 256), notifyText(body, 1024)
}

// notifyText is s as a notification says it: no NUL, which no command takes,
// and at most n bytes of whole characters.
func notifyText(s string, n int) string {
	s = strings.TrimSpace(strings.ReplaceAll(s, "\x00", ""))
	if len(s) > n {
		s = s[:n]
	}
	return strings.ToValidUTF8(s, "")
}

// The balloon's title and text, for the PowerShell that shows it.
const (
	notifyTitleEnv = "MAGPIE_NOTIFY_TITLE"
	notifyBodyEnv  = "MAGPIE_NOTIFY_BODY"
)

// showWindowsBalloon shows a tray balloon on Windows when the WinRT toast
// API refuses a notification. The words go in the environment so nothing
// reads them as PowerShell code.
func showWindowsBalloon(title, body string) error {
	title, body = notifyWords(title, body)
	if title == "" && body == "" {
		return nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	ps := `Add-Type -AssemblyName System.Windows.Forms; $n = New-Object System.Windows.Forms.NotifyIcon; $n.Icon = [System.Drawing.SystemIcons]::Information; $n.BalloonTipTitle = $env:` + notifyTitleEnv + `; $n.BalloonTipText = $env:` + notifyBodyEnv + ` + ' '; $n.Visible = $true; $n.ShowBalloonTip(4000); Start-Sleep -Milliseconds 4200; $n.Dispose()`
	cmd := proc.CommandContext(ctx, "powershell.exe", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", ps)
	cmd.Env = append(os.Environ(), notifyTitleEnv+"="+title, notifyBodyEnv+"="+body)
	return cmd.Run()
}

// bodyText keeps a Linux notification's body the text it is: there a body
// is markup, links and pictures included, and an account's, a vendor's or
// a folder's name is in it.
var bodyText = strings.NewReplacer("&", "&amp;", "<", "&lt;", ">", "&gt;")

// notice is the notification sent as id: on Linux under clickCategory.
func notice(goos, id, title, body string) notifications.NotificationOptions {
	title, body = notifyWords(title, body)
	o := notifications.NotificationOptions{ID: id, Title: title, Body: body}
	if goos == "linux" {
		o.Body = bodyText.Replace(body)
		o.CategoryID = clickCategory.ID
	}
	return o
}

// clickView is the page a response to a notification opens, "" for none.
// A click on an alert opens Usage; on a value masked, the 脱敏 page at the
// request that masked it. On a turn's end, where the user goes is their
// agent, not magpie. On Linux only a click (linuxClick) is one: an alert
// dismissed there opened the main window, maximised if it was left so,
// over the desktop with the focus (#2513).
func clickView(goos string, r notifications.NotificationResponse) string {
	if strings.HasPrefix(r.ID, turnNotice) || goos == "linux" && r.ActionIdentifier != linuxClick {
		return ""
	}
	if rest, ok := strings.CutPrefix(r.ID, maskNotice); ok {
		key, _, _ := strings.Cut(rest, "-")
		if _, err := strconv.ParseInt(key, 10, 64); err != nil || key == "0" {
			return "masking"
		}
		return "masking&key=" + key
	}
	return "usage"
}

// watchAlerts tells the user, with a notification, of a window used past
// the share or a balance fallen to the amount set in Settings (#368).
func (h *host) watchAlerts() {
	n := &notifier{h: h}
	wake := make(chan struct{}, 1)
	onAlerts = func() {
		// the Mac's question asked as the alert is turned on, not later
		// when one is due and the user is elsewhere
		go n.allowed()
		select {
		case wake <- struct{}{}:
		default:
		}
	}
	notifyProblem = n.problem
	go func() {
		<-h.ready
		// set before this run: asked now, so Settings can say if it was refused
		if s := settings.Load(); s.UsageAlert > 0 || s.BalanceAlert > 0 || s.ResetReminder > 0 || s.TurnDoneAlert > 0 || s.MaskAlert {
			go n.allowed()
		}
		// a value masked for the first time (Must2333 on X)
		masks := newMaskAlerts(func() bool { return settings.Load().MaskAlert }, func(m maskNote) {
			title, body := maskAlertText(trayLang(settings.Load().Lang, systemLang), m, agentName)
			n.sendAs(fmt.Sprintf("%s%d-", maskNotice, m.Key), title, body)
		})
		gateway.OnMasked = masks.add
		// an agent's turn done, past the length set (itieniu on X)
		gateway.TurnDone = func(t gateway.TurnEnd) {
			title, body := turnDoneText(trayLang(settings.Load().Lang, systemLang), agentName(t.Agent), t)
			n.sendAs(turnNotice, title, body)
		}
		provider.WatchQuotas(context.Background(), wake, func(a provider.QuotaAlert) {
			s := settings.Load()
			title, body := alertText(trayLang(s.Lang, systemLang), a, s.BalanceAlert, s.QuotaLeft, time.Now())
			n.send(title, body)
		})
	}()
}
