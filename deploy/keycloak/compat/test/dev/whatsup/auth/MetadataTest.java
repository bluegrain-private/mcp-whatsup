package dev.whatsup.auth;
public class MetadataTest {
    public static void main(String[] args) throws Exception {
        var metadata = CompatibleCimdExecutor.decodeMetadata("""
            {"client_id":"https://chatgpt.com/oauth/codex/client.json",
             "redirect_uris":["http://127.0.0.1/callback"],"token_endpoint_auth_method":"none",
             "token_endpoint_auth_methods_supported":["none"],"scope":"wa:read"}
            """);
        assert metadata.getRedirectUris().equals(java.util.List.of("http://127.0.0.1/callback"));
        assert metadata.getTokenEndpointAuthMethod().equals("none");
        assert metadata.getScope().equals("wa:read");
        boolean rejected = false;
        try { CompatibleCimdExecutor.decodeMetadata("{\"redirect_uris\":{\"invalid\":true}}"); }
        catch (java.io.IOException expected) { rejected = true; }
        assert rejected;
        System.out.println("PASS extensible CIMD metadata parsing; known typed fields retained and validated");
    }
}
