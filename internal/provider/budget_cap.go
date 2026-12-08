package provider

import (
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/fx"
)

// SpendMonthlyReset is a monthly spend cap's own reset time: day of the
// month, local time, and IANA zone. Day 29-31 uses the month's last day
// where that month is shorter. Zone empty follows local time.
type SpendMonthlyReset struct {
	Day    int    `json:"day"`
	Hour   int    `json:"hour"`
	Minute int    `json:"minute"`
	Zone   string `json:"zone,omitempty"`
}

// SpendCap is a budget or spend cap over Period, which is SpendDay,
// SpendWeek, SpendMonth or SpendTotal (in all, counted from Since).
//
// The amount is USD: what holds routing, as magpie's usage prices its
// calls. A cap may also be typed in yuan: CNY keeps the amount as typed
// and Rate the dollar's rate in yuan when it was set, while USD stays its
// value at that rate.
type SpendCap struct {
	USD float64 `json:"usd"`
	// CNY is the amount when it was typed in yuan; USD is then filled at
	// Rate once kept.
	CNY *float64 `json:"cny,omitempty"`
	// Rate is the yuan a dollar was counted at when typed in yuan; 0 for USD.
	Rate    float64            `json:"rate,omitempty"`
	Period  string             `json:"period"`
	Monthly *SpendMonthlyReset `json:"monthly,omitempty"`
	Since   time.Time          `json:"since,omitzero"`
}

// Amount is the cap as typed and its currency, "cny" or "usd".
func (c SpendCap) Amount() (float64, string) {
	if c.CNY != nil {
		return *c.CNY, "cny"
	}
	return c.USD, "usd"
}

// The periods a spend cap or budget counts over.
const (
	SpendDay   = "day"
	SpendMonth = "month"
	SpendTotal = "total"
)

// MaxSpendCap bounds a spend cap or budget, in USD or yuan.
const MaxSpendCap = 1_000_000

// cnyPerUSD is the dollar's rate in yuan magpie last learned, false when
// it has never learned one; never waited for.
var cnyPerUSD = func() (float64, bool) {
	r, ok := fx.Known()
	return r.CNYPerUSD, ok && r.CNYPerUSD > 0
}

// Window is the period c counts over at now: when it began and when the
// next begins, zero for a cap in all, which never renews.
func (c SpendCap) Window(now time.Time) (start, reset time.Time) {
	loc := now.Location()
	y, m, d := now.Date()
	switch c.Period {
	case SpendMonth:
		return time.Date(y, m, 1, 0, 0, 0, 0, loc), time.Date(y, m+1, 1, 0, 0, 0, 0, loc)
	case SpendWeek:
		// a provider's budget's (budget.go): from Monday, as a gateway
		// key's weekly limit (access.Window)
		back := (int(now.Weekday()) + 6) % 7
		return time.Date(y, m, d-back, 0, 0, 0, 0, loc), time.Date(y, m, d-back+7, 0, 0, 0, 0, loc)
	case SpendTotal:
		return c.Since, time.Time{}
	}
	return time.Date(y, m, d, 0, 0, 0, 0, loc), time.Date(y, m, d+1, 0, 0, 0, 0, loc)
}

// prepareSpendCap fills in what a cap typed by a caller leaves out: one in
// yuan has USD worked out at the dollar's rate in yuan magpie last learned
// (never a guess), and Rate kept with it so what it shows stays what it is
// held at. Either currency is then checked with its period and reset.
func prepareSpendCap(c *SpendCap) error {
	*c = normalizeSpendCap(*c)
	if c.CNY != nil {
		if c.USD != 0 {
			return fmt.Errorf("a spend cap is in USD or in yuan, not both")
		}
		rate, known := cnyPerUSD()
		if !known || rate <= 0 {
			return fmt.Errorf("a spend cap in yuan needs the dollar's rate in yuan, which magpie hasn't learned yet; try again in a moment, or set the cap in USD")
		}
		c.Rate = rate
		c.USD = *c.CNY / rate
	}
	return checkSpendCap(*c)
}

// normalizeSpendCap removes harmless whitespace from a custom zone.
func normalizeSpendCap(c SpendCap) SpendCap {
	if c.Monthly != nil {
		r := *c.Monthly
		r.Zone = strings.TrimSpace(r.Zone)
		c.Monthly = &r
	}
	return c
}

// checkSpendCap says what is wrong with a cap as it is kept, nil when
// nothing is.
func checkSpendCap(c SpendCap) error {
	switch c.Period {
	case SpendDay, SpendMonth, SpendTotal:
	default:
		return fmt.Errorf("a spend cap is per %s, per %s or in all (%s), not %q", SpendDay, SpendMonth, SpendTotal, c.Period)
	}
	if c.CNY != nil {
		if !(*c.CNY > 0 && *c.CNY <= MaxSpendCap) || math.IsNaN(*c.CNY) {
			return fmt.Errorf("a spend cap is an amount in yuan above 0 and up to %d, not %v", MaxSpendCap, *c.CNY)
		}
		if !(c.Rate > 0) || math.IsNaN(c.Rate) {
			return fmt.Errorf("a spend cap in yuan needs the dollar's rate in yuan it was set at, not %v", c.Rate)
		}
		if !(c.USD > 0 && c.USD <= MaxSpendCap) || math.IsNaN(c.USD) {
			return fmt.Errorf("a spend cap in yuan works out to %v USD, not above 0 and up to %d", c.USD, MaxSpendCap)
		}
		return checkSpendCapReset(c)
	}
	if !(c.USD > 0 && c.USD <= MaxSpendCap) || math.IsNaN(c.USD) {
		return fmt.Errorf("a spend cap is an amount in USD above 0 and up to %d, not %v", MaxSpendCap, c.USD)
	}
	return checkSpendCapReset(c)
}

// checkSpendCapAmount says what is wrong with the period and the amount c
// types, before a cap in yuan is worked out in USD.
func checkSpendCapAmount(c SpendCap) error {
	switch c.Period {
	case SpendDay, SpendMonth, SpendTotal:
	default:
		return fmt.Errorf("a spend cap is per %s, per %s or in all (%s), not %q", SpendDay, SpendMonth, SpendTotal, c.Period)
	}
	if c.CNY != nil {
		if c.USD != 0 {
			return fmt.Errorf("a spend cap is in USD or in yuan, not both")
		}
		v := *c.CNY
		if !(v > 0 && v <= MaxSpendCap) || math.IsNaN(v) {
			return fmt.Errorf("a spend cap is an amount in yuan above 0 and up to %d, not %v", MaxSpendCap, v)
		}
		return checkSpendCapReset(c)
	}
	if !(c.USD > 0 && c.USD <= MaxSpendCap) || math.IsNaN(c.USD) {
		return fmt.Errorf("a spend cap is an amount in USD above 0 and up to %d, not %v", MaxSpendCap, c.USD)
	}
	return checkSpendCapReset(c)
}

// checkSpendCapReset says what is wrong with a custom monthly reset, nil
// when none is set or every part is in range for a monthly cap.
func checkSpendCapReset(c SpendCap) error {
	if c.Monthly == nil {
		return nil
	}
	if c.Period != SpendMonth {
		return fmt.Errorf("a custom reset is for a monthly spend cap, not %s", c.Period)
	}
	r := c.Monthly
	if r.Day < 1 || r.Day > 31 {
		return fmt.Errorf("a monthly spend cap resets on a day from 1 to 31, not %d", r.Day)
	}
	if r.Hour < 0 || r.Hour > 23 {
		return fmt.Errorf("a monthly spend cap resets at an hour from 0 to 23, not %d", r.Hour)
	}
	if r.Minute < 0 || r.Minute > 59 {
		return fmt.Errorf("a monthly spend cap resets at a minute from 0 to 59, not %d", r.Minute)
	}
	if r.Zone != "" && (r.Zone == "Local" || !ValidZone(r.Zone)) {
		return fmt.Errorf("a monthly spend cap's time zone is an IANA name such as Asia/Shanghai, not %q", r.Zone)
	}
	return nil
}

// ParseSpendCap reads a spend cap as the CLI takes it: an amount in USD
// ("20", "$20", "12.5") or in yuan ("¥140", "140cny", "140 rmb", "140元")
// and its period (day, month or total, per day by default); off for none
// (nil). A cap in yuan is worked out in USD when it is saved, at the rate
// magpie last learned.
func ParseSpendCap(amount, period string) (*SpendCap, error) {
	a := strings.ToLower(strings.TrimSpace(amount))
	switch a {
	case "off", "none", "no", "-":
		return nil, nil
	}
	cny := false
	for _, s := range []string{"¥", "￥", "cny", "rmb"} {
		if strings.HasPrefix(a, s) {
			a, cny = strings.TrimPrefix(a, s), true
		}
	}
	for _, s := range []string{"元", "cny", "rmb", "yuan"} {
		if strings.HasSuffix(a, s) {
			a, cny = strings.TrimSuffix(a, s), true
		}
	}
	if !cny {
		a = strings.TrimSuffix(strings.TrimPrefix(a, "$"), "usd")
	}
	v, err := strconv.ParseFloat(strings.ReplaceAll(strings.TrimSpace(a), ",", ""), 64)
	if err != nil {
		return nil, fmt.Errorf("a spend cap is an amount in USD (20, 12.5), in yuan (¥140) or off, not %q", amount)
	}
	per := strings.ToLower(strings.TrimSpace(period))
	switch per {
	case "", "daily", "a-day", "per-day":
		per = SpendDay
	case "monthly", "a-month", "per-month":
		per = SpendMonth
	case "all", "in-all", "ever":
		per = SpendTotal
	}
	c := SpendCap{USD: v, Period: per}
	if cny {
		c = SpendCap{CNY: &v, Period: per}
	}
	if err := checkSpendCapAmount(c); err != nil {
		return nil, err
	}
	return &c, nil
}
