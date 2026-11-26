package dev.whatsup.auth;

import org.keycloak.models.KeycloakSession;
import org.keycloak.protocol.oauth2.cimd.clientpolicy.executor.ClientIdMetadataDocumentExecutor;
import org.keycloak.protocol.oauth2.cimd.clientpolicy.executor.ClientIdMetadataDocumentExecutorFactory;
import org.keycloak.services.clientpolicy.executor.ClientPolicyExecutorProvider;

public final class CompatibleCimdExecutorFactory extends ClientIdMetadataDocumentExecutorFactory {
    public static final String ID = "whatsup-compatible-cimd";
    @Override public String getId() { return ID; }
    @Override public ClientPolicyExecutorProvider<ClientIdMetadataDocumentExecutor.Configuration> create(KeycloakSession session) {
        return new CompatibleCimdExecutor(session, providerConfig);
    }
}
