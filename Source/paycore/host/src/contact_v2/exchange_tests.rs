use super::*;

#[test]
fn nostr_reply_is_tied_to_channel_request_and_recipient() -> Result<()> {
    let a = card(7)?;
    let b = card(8)?;
    let sent = Introduction::request(a.clone(), &b)?;
    let bytes = sent.encode()?;
    let request = Introduction::received(&bytes, &identity(8)?, a.channels().nostr, None)?;
    assert_eq!(request.encode()?, sent.encode()?);
    let mut book = Book::new(&identity(8)?);
    assert!(book.accept(&a, Evidence::Nostr(&sent), &[], false).is_err());
    book.accept(&a, Evidence::Nostr(&request), &[], false)?;
    assert!(Introduction::received(&bytes, &identity(9)?, a.channels().nostr, None).is_err());
    assert!(Introduction::received(&bytes, &identity(8)?, [99; 32], None).is_err());
    let reply = request.accept(b.clone())?;
    assert!(reply.accept(a.clone()).is_err());
    let bytes = reply.encode()?;
    let other = Introduction::request(a, &b)?;
    let receive = |bytes: &[u8], pending: Option<&Introduction>| {
        Introduction::received(bytes, &identity(7)?, b.channels().nostr, pending)
    };
    assert!(receive(&bytes, None).is_err());
    assert!(receive(&bytes, Some(&other)).is_err());
    assert_eq!(receive(&bytes, Some(&sent))?.encode()?, reply.encode()?);
    let mut longer = bytes;
    longer.push(0);
    assert!(receive(&longer, Some(&sent)).is_err());
    Ok(())
}
