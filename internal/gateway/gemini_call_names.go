package gateway

import (
	"bytes"
	"cmp"
	"encoding/json"

	"github.com/tidwall/gjson"
)

// geminiResultNamesOut is a Gemini request, relayed as the client wrote
// it, with each functionResponse that names nothing ("", null, no name)
// named as the functionCall it answers by id, else unnamedTool: Google
// turns a response with no name away, and the whole request with it
// ("contents[2].parts[0].function_response.name: Name cannot be empty",
// #9765). An Interactions function_result may leave its name out, and
// comes this way. A body with none comes back byte for byte.
func geminiResultNamesOut(body []byte) []byte {
	if !bytes.Contains(body, []byte(`functionResponse"`)) && !bytes.Contains(body, []byte(`function_response"`)) {
		return body
	}
	calls, responses := []string{"functionCall", "function_call"}, []string{"functionResponse", "function_response"}
	called := map[string]string{}
	nameless := false
	list := gjson.GetBytes(body, "contents")
	list.ForEach(func(_, c gjson.Result) bool {
		c.Get("parts").ForEach(func(_, p gjson.Result) bool {
			for _, k := range calls {
				if f := p.Get(k); f.Get("id").String() != "" && f.Get("name").String() != "" {
					called[f.Get("id").String()] = f.Get("name").String()
				}
			}
			for _, k := range responses {
				if f := p.Get(k); f.IsObject() && f.Get("name").String() == "" {
					nameless = true
				}
			}
			return true
		})
		return true
	})
	if !nameless {
		return body
	}
	var contents []map[string]json.RawMessage
	if json.Unmarshal([]byte(list.Raw), &contents) != nil {
		return body
	}
	for _, c := range contents {
		var parts []map[string]json.RawMessage
		if json.Unmarshal(c["parts"], &parts) != nil {
			continue
		}
		changed := false
		for _, p := range parts {
			for _, k := range responses {
				var f map[string]json.RawMessage
				if json.Unmarshal(p[k], &f) != nil || f == nil || gjson.GetBytes(p[k], "name").String() != "" {
					continue
				}
				name, err := marshalPlain(cmp.Or(called[gjson.GetBytes(p[k], "id").String()], unnamedTool))
				if err != nil {
					return body
				}
				f["name"] = name
				if p[k], err = marshalPlain(f); err != nil {
					return body
				}
				changed = true
			}
		}
		if !changed {
			continue
		}
		b, err := marshalPlain(parts)
		if err != nil {
			return body
		}
		c["parts"] = b
	}
	b, err := marshalPlain(contents)
	if err != nil {
		return body
	}
	return withTopValue(body, "contents", b)
}
