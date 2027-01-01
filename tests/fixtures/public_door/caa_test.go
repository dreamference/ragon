// The image's build runs this: the decision for every kind of order, also those no rig test makes.

package va

import (
	"testing"

	"github.com/miekg/dns"
)

func TestCAADecision(t *testing.T) {
	const node, other = "https://pebble/account/1", "https://pebble/account/2"
	only := &dns.CAA{Tag: "issue", Value: "letsencrypt.org; validationmethods=http-01; accounturi=" + node}
	nobody := &dns.CAA{Tag: "issue", Value: ";"}
	wildAll := &dns.CAA{Tag: "issuewild", Value: "letsencrypt.org"}
	wildNobody := &dns.CAA{Tag: "issuewild", Value: ";"}
	for _, one := range []struct {
		what            string
		records         []*dns.CAA
		wildcard        bool
		method, account string
		allowed         bool
	}{
		{"no record", nil, false, "http-01", other, true},
		{"the account and the method", []*dns.CAA{only}, false, "http-01", node, true},
		{"another account", []*dns.CAA{only}, false, "http-01", other, false},
		{"another method", []*dns.CAA{only}, false, "dns-01", node, false},
		{"issue speaks for a wildcard too", []*dns.CAA{nobody}, true, "dns-01", node, false},
		{"issuewild forbids a wildcard", []*dns.CAA{{Tag: "issue", Value: "letsencrypt.org"}, wildNobody}, true, "dns-01", node, false},
		{"issuewild allows a wildcard", []*dns.CAA{nobody, wildAll}, true, "dns-01", node, true},
		{"issuewild is silent about a name", []*dns.CAA{nobody, wildAll}, false, "http-01", node, false},
		{"issuewild alone forbids no name", []*dns.CAA{wildNobody}, false, "http-01", node, true},
	} {
		why := caaDecision(one.records, one.wildcard, one.method, one.account)
		if (why == "") != one.allowed {
			t.Errorf("%s: allowed %v, want %v (%s)", one.what, why == "", one.allowed, why)
		}
	}
}
