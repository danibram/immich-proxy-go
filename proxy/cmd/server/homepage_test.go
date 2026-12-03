package main

import (
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestRedirectHomepage(t *testing.T) {
	for _, method := range []string{http.MethodGet, http.MethodHead} {
		t.Run(method, func(t *testing.T) {
			request := httptest.NewRequest(method, "/?source=private", nil)
			response := httptest.NewRecorder()
			redirectHomepage(response, request)

			if response.Code != http.StatusFound {
				t.Fatalf("status = %d, want %d", response.Code, http.StatusFound)
			}
			if location := response.Header().Get("Location"); location != projectHomepageURL {
				t.Errorf("Location = %q, want %q", location, projectHomepageURL)
			}
			if method == http.MethodHead && response.Body.Len() != 0 {
				t.Error("HEAD response has a body")
			}
		})
	}
}
