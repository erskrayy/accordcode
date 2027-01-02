package su.accordcode.work;

import android.content.Context;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import java.io.File;
import java.io.IOException;
import java.security.KeyStore;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.Cipher;
import javax.crypto.spec.GCMParameterSpec;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Base64;

/** Android-only binding of the independent phone-chat repository to Android Keystore. */
final class PhoneChatStore extends PhoneChatRepository {
    private static final String ALIAS="accordcode.phone-chat.aes.v1";
    private static PhoneChatStore instance;
    static synchronized PhoneChatStore get(Context context)throws Exception {if(instance==null)instance=new PhoneChatStore(context.getApplicationContext());return instance;}
    private PhoneChatStore(Context context)throws Exception{super(file(context),key(file(context).exists()));}
    private static File file(Context context)throws IOException {File dir=context.getApplicationContext().getNoBackupFilesDir();if(dir==null)throw new IOException("Phone chat private storage is unavailable.");return new File(dir,"phone-chat-v1.bin");}
    private static synchronized SecretKey key(boolean existingFile)throws Exception {
        try{
            KeyStore store=KeyStore.getInstance("AndroidKeyStore");store.load(null);java.security.Key existing=store.getKey(ALIAS,null);
            if(existing instanceof SecretKey)return (SecretKey)existing;
            if(existingFile||existing!=null)throw new IOException();
            KeyGenerator generator=KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES,"AndroidKeyStore");
            generator.init(new KeyGenParameterSpec.Builder(ALIAS,KeyProperties.PURPOSE_ENCRYPT|KeyProperties.PURPOSE_DECRYPT).setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).setKeySize(256).setRandomizedEncryptionRequired(true).build());
            return generator.generateKey();
        }catch(Exception ignored){throw new IOException("Phone chat encryption key is unavailable. Existing encrypted data was not reset.");}
    }

    private static String oauthAlias(String profileId)throws IOException{
        if(profileId==null||!profileId.matches("[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}"))throw new IOException("Invalid OAuth profile.");
        return "accordcode.phone.openrouter.oauth.v1."+profileId;
    }
    private static byte[] oauthAAD(String profileId){
        return (profileId+"\nopenrouter_oauth\nhttps://openrouter.ai/api/v1\nchat_completions").getBytes(StandardCharsets.UTF_8);
    }
    @Override protected String sealOAuthKey(String profileId,String token)throws Exception{
        if(token==null||!token.matches("sk-or-[A-Za-z0-9_-]{16,512}"))throw new IOException("Invalid OpenRouter credential.");
        String alias=oauthAlias(profileId);
        KeyStore ks=KeyStore.getInstance("AndroidKeyStore");ks.load(null);
        if(ks.containsAlias(alias))throw new IOException("OAuth profile key already exists.");
        boolean generated=false;
        byte[] plain=token.getBytes(StandardCharsets.US_ASCII);
        try{
            KeyGenerator gen=KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES,"AndroidKeyStore");
            gen.init(new KeyGenParameterSpec.Builder(alias,KeyProperties.PURPOSE_ENCRYPT|KeyProperties.PURPOSE_DECRYPT).setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).setKeySize(256).setRandomizedEncryptionRequired(true).build());
            SecretKey accountKey=gen.generateKey();generated=true;
            Cipher cipher=Cipher.getInstance("AES/GCM/NoPadding");cipher.init(Cipher.ENCRYPT_MODE,accountKey);cipher.updateAAD(oauthAAD(profileId));
            byte[] iv=cipher.getIV();if(iv==null||iv.length!=12)throw new IOException();
            byte[] enc=cipher.doFinal(plain),blob=new byte[12+enc.length];
            System.arraycopy(iv,0,blob,0,12);System.arraycopy(enc,0,blob,12,enc.length);
            try{return Base64.getUrlEncoder().withoutPadding().encodeToString(blob);}finally{Arrays.fill(blob,(byte)0);Arrays.fill(enc,(byte)0);}
        }catch(Exception e){if(generated)try{ks.deleteEntry(alias);}catch(Exception ignored){}throw new IOException("Unable to protect OpenRouter credential.");}
        finally{Arrays.fill(plain,(byte)0);}
    }
    @Override protected String unsealOAuthKey(String profileId,String sealed)throws Exception{
        try{
            if(sealed==null||sealed.length()>8192)throw new IOException();
            byte[] blob=Base64.getUrlDecoder().decode(sealed);
            if(blob.length<29)throw new IOException();
            byte[] plain=null;
            try{
                KeyStore ks=KeyStore.getInstance("AndroidKeyStore");ks.load(null);
                java.security.Key accountKey=ks.getKey(oauthAlias(profileId),null);
                if(!(accountKey instanceof SecretKey))throw new IOException();
                Cipher cipher=Cipher.getInstance("AES/GCM/NoPadding");cipher.init(Cipher.DECRYPT_MODE,accountKey,new GCMParameterSpec(128,Arrays.copyOf(blob,12)));cipher.updateAAD(oauthAAD(profileId));
                plain=cipher.doFinal(blob,12,blob.length-12);
                String token=new String(plain,StandardCharsets.US_ASCII);
                if(!token.matches("sk-or-[A-Za-z0-9_-]{16,512}"))throw new IOException();
                return token;
            }finally{Arrays.fill(blob,(byte)0);if(plain!=null)Arrays.fill(plain,(byte)0);}
        }catch(Exception e){throw new IOException("OpenRouter credential unavailable. Reconnect explicitly; no fallback.");}
    }
    @Override protected void deleteOAuthKey(String profileId)throws Exception{
        String alias=oauthAlias(profileId);
        KeyStore ks=KeyStore.getInstance("AndroidKeyStore");ks.load(null);
        if(ks.containsAlias(alias))ks.deleteEntry(alias);
    }
}
