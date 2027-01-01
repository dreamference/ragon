// Added to Pebble's package va by the rig's Dockerfile: Pebble itself never asks for CAA records.
// The rules are those of RFC 8659 and RFC 8657, as Let's Encrypt applies them.

package va

import (
	"context"
	"fmt"
	"strings"

	"github.com/miekg/dns"

	"github.com/letsencrypt/pebble/v2/acme"
	"github.com/letsencrypt/pebble/v2/core"
)

// The name this authority answers to in a CAA record: the one the product writes.
const caaIssuer = "letsencrypt.org"

// withCAA turns a proven challenge into a refusal when the name's CAA records do not allow it.
func (va VAImpl) withCAA(task *vaTask, result *core.ValidationRecord) *core.ValidationRecord {
	if result.Error != nil {
		return result
	}
	why := va.caaRefusal(task)
	if why == "" {
		return result
	}
	why = fmt.Sprintf("CAA refuses %s to %s: %s", task.Identifier.Value, task.AccountURL, why)
	va.log.Print(why)
	result.Error = &acme.ProblemDetails{
		Type:       "urn:ietf:params:acme:error:caa",
		Detail:     why,
		HTTPStatus: 403,
	}
	return result
}

// caaRefusal says why the records forbid the order; "" when they allow it.
func (va VAImpl) caaRefusal(task *vaTask) string {
	records, err := va.caaRecords(strings.TrimPrefix(task.Identifier.Value, "*."))
	if err != nil {
		return err.Error()
	}
	return caaDecision(records, task.Wildcard, task.Challenge.Type, task.AccountURL)
}

// caaDecision reads the records that count for one order; "" when they allow it.
func caaDecision(records []*dns.CAA, wildcard bool, method, account string) string {
	var issue, issueWild []string
	for _, record := range records {
		switch strings.ToLower(record.Tag) {
		case "issue":
			issue = append(issue, record.Value)
		case "issuewild":
			issueWild = append(issueWild, record.Value)
		case "iodef", "issuemail", "contactemail", "contactphone":
		default:
			if record.Flag&128 != 0 {
				return fmt.Sprintf("unknown critical tag %q", record.Tag)
			}
		}
	}
	if wildcard && len(issueWild) > 0 {
		issue = issueWild
	}
	if len(issue) == 0 {
		return ""
	}
	for _, value := range issue {
		if caaAllows(value, method, account) {
			return ""
		}
	}
	return fmt.Sprintf("no record of %q allows it", issue)
}

// caaRecords finds the records that count: those of the nearest name upwards that has any.
func (va VAImpl) caaRecords(name string) ([]*dns.CAA, error) {
	labels := dns.SplitDomainName(name)
	for start := range labels {
		owner := dns.Fqdn(strings.Join(labels[start:], "."))
		found, err := va.caaAt(owner)
		if err != nil || len(found) > 0 {
			return found, err
		}
	}
	return nil, nil
}

func (va VAImpl) caaAt(owner string) ([]*dns.CAA, error) {
	ctx, cancel := context.WithTimeout(context.Background(), validationTimeout)
	defer cancel()
	question := new(dns.Msg)
	question.SetQuestion(owner, dns.TypeCAA)
	reply, _, err := va.dnsClient.ExchangeContext(ctx, question, va.customResolverAddr)
	if err != nil {
		return nil, fmt.Errorf("the CAA lookup of %s failed: %w", owner, err)
	}
	if reply.Rcode != dns.RcodeSuccess && reply.Rcode != dns.RcodeNameError {
		return nil, fmt.Errorf("the CAA lookup of %s got %s", owner, dns.RcodeToString[reply.Rcode])
	}
	var found []*dns.CAA
	for _, answer := range reply.Answer {
		if record, ok := answer.(*dns.CAA); ok {
			found = append(found, record)
		}
	}
	return found, nil
}

// caaAllows reads one value: `issuer; name=value; name=value`. An unreadable one allows nothing.
func caaAllows(value, method, account string) bool {
	parts := strings.Split(value, ";")
	if !strings.EqualFold(strings.TrimSpace(parts[0]), caaIssuer) {
		return false
	}
	seen := map[string]bool{}
	for _, part := range parts[1:] {
		if strings.TrimSpace(part) == "" {
			continue
		}
		name, given, ok := strings.Cut(strings.TrimSpace(part), "=")
		name = strings.ToLower(strings.TrimSpace(name))
		given = strings.TrimSpace(given)
		if !ok || seen[name] {
			return false
		}
		seen[name] = true
		switch name {
		case "accounturi":
			if given != account {
				return false
			}
		case "validationmethods":
			listed := false
			for _, one := range strings.Split(given, ",") {
				listed = listed || strings.TrimSpace(one) == method
			}
			if !listed {
				return false
			}
		}
	}
	return true
}
