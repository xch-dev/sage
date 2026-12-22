import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { logoutAndUpdateState } from '@/state';
import { useNavigate } from 'react-router-dom';

/** Closes the open wallet, then goes to the wallet list or `destination`. */
export function useLogout(destination = '/') {
  const { addError } = useErrors();
  const navigate = useNavigate();

  return () =>
    logoutAndUpdateState()
      .then(() => navigate(destination))
      .catch((error) => addError(toCustomError(error)));
}
